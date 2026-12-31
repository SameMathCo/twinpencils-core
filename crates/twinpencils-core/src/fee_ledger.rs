//! Deterministic fee, adjustment, waiver, refund, and counterfactual phantom-interest engine.
//! Evaluates ordered fee-ledger.v1 events and audits retroactive interest remediation.

use crate::calendar::resolve_rate_millionths;
use crate::date::Ymd;
use crate::fixed_monthly::{try_level_payment_cents_millionths, try_monthly_interest_cents_millionths};
use crate::rounding::{round_rational, RoundingMode};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};

pub const FEE_LEDGER_VERSION: &str = "fee-ledger.v1";

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FeeTier {
    pub up_to_balance_cents: Option<i64>,
    pub fee_cents: i64,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FeeCalculationRule {
    pub mode: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub flat_cents: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub rate_bps: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_cents: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_cents: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub tiers: Option<Vec<FeeTier>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FeeRuleDefinition {
    pub code: String,
    pub label: String,
    pub category: String,
    pub policy: String,
    pub calculation: FeeCalculationRule,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub grace_days: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_occurrences_per_period: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_occurrences_lifetime: Option<i64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anti_pyramiding: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub exempt_channels: Option<Vec<String>>,
    pub capitalizes_to_principal: bool,
    pub accrues_interest: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FeeLedgerContract {
    pub start_date: String,
    pub principal_cents: i64,
    #[serde(default = "crate::calendar::rate_not_given", skip_serializing_if = "crate::calendar::is_rate_not_given")]
    pub annual_rate_bps: i64,
    /// Optional exact annual interest rate as a percentage (e.g. `11.987`, overrides `annualRateBps`, #104).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub annual_rate_pct: Option<f64>,
    pub term_months: u32,
    pub waterfall: String,
    pub fee_rules: Vec<FeeRuleDefinition>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "type", deny_unknown_fields)]
pub enum FeeLedgerEvent {
    #[serde(rename = "payment", rename_all = "camelCase")]
    Payment {
        id: String,
        sequence: usize,
        effective_date: String,
        period: u32,
        amount_cents: i64,
        #[serde(skip_serializing_if = "Option::is_none")]
        channel: Option<String>,
    },
    #[serde(rename = "fee_assess", rename_all = "camelCase")]
    FeeAssess {
        id: String,
        sequence: usize,
        effective_date: String,
        period: u32,
        fee_code: String,
        amount_cents: i64,
        #[serde(skip_serializing_if = "Option::is_none")]
        channel: Option<String>,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    #[serde(rename = "fee_waive", rename_all = "camelCase")]
    FeeWaive {
        id: String,
        sequence: usize,
        effective_date: String,
        period: u32,
        fee_id: String,
        amount_cents: i64,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    #[serde(rename = "fee_refund", rename_all = "camelCase")]
    FeeRefund {
        id: String,
        sequence: usize,
        effective_date: String,
        period: u32,
        fee_id: String,
        amount_cents: i64,
        mode: String,
        #[serde(skip_serializing_if = "Option::is_none")]
        reason: Option<String>,
    },
    #[serde(rename = "interest_adjust", rename_all = "camelCase")]
    InterestAdjust {
        id: String,
        sequence: usize,
        effective_date: String,
        period: u32,
        amount_cents: i64,
        #[serde(skip_serializing_if = "Option::is_none")]
        reference_fee_id: Option<String>,
        reason: String,
    },
}

impl FeeLedgerEvent {
    fn id(&self) -> &str {
        match self {
            Self::Payment { id, .. }
            | Self::FeeAssess { id, .. }
            | Self::FeeWaive { id, .. }
            | Self::FeeRefund { id, .. }
            | Self::InterestAdjust { id, .. } => id,
        }
    }
    fn sequence(&self) -> usize {
        match self {
            Self::Payment { sequence, .. }
            | Self::FeeAssess { sequence, .. }
            | Self::FeeWaive { sequence, .. }
            | Self::FeeRefund { sequence, .. }
            | Self::InterestAdjust { sequence, .. } => *sequence,
        }
    }
    fn effective_date(&self) -> &str {
        match self {
            Self::Payment { effective_date, .. }
            | Self::FeeAssess { effective_date, .. }
            | Self::FeeWaive { effective_date, .. }
            | Self::FeeRefund { effective_date, .. }
            | Self::InterestAdjust { effective_date, .. } => effective_date,
        }
    }
    fn period(&self) -> u32 {
        match self {
            Self::Payment { period, .. }
            | Self::FeeAssess { period, .. }
            | Self::FeeWaive { period, .. }
            | Self::FeeRefund { period, .. }
            | Self::InterestAdjust { period, .. } => *period,
        }
    }
    fn with_sequence(&self, seq: usize) -> Self {
        let mut c = self.clone();
        match &mut c {
            Self::Payment { sequence, .. }
            | Self::FeeAssess { sequence, .. }
            | Self::FeeWaive { sequence, .. }
            | Self::FeeRefund { sequence, .. }
            | Self::InterestAdjust { sequence, .. } => *sequence = seq,
        }
        c
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FeeLedgerInput {
    pub version: String,
    pub loan_id: String,
    pub as_of: String,
    pub contract: FeeLedgerContract,
    pub events: Vec<FeeLedgerEvent>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeeInstance {
    pub fee_id: String,
    pub fee_code: String,
    pub label: String,
    pub category: String,
    pub period: u32,
    pub assessed_date: String,
    pub assessed_cents: i64,
    pub expected_cap_cents: i64,
    pub capitalizes_to_principal: bool,
    pub accrues_interest: bool,
    pub paid_cents: i64,
    pub waived_cents: i64,
    pub refunded_cents: i64,
    pub remaining_unpaid_cents: i64,
    pub reversed_date: Option<String>,
    pub refund_mode: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeeLedgerStep {
    pub sequence: usize,
    pub event_id: String,
    pub effective_date: String,
    pub period: u32,
    #[serde(rename = "type")]
    pub event_type: String,
    pub summary: String,
    pub opening_principal_cents: i64,
    pub accrued_interest_cents: i64,
    pub allocated_interest_cents: i64,
    pub allocated_fees_cents: i64,
    pub allocated_principal_cents: i64,
    pub fee_delta_cents: i64,
    pub interest_adjust_cents: i64,
    pub closing_principal_cents: i64,
    pub closing_unpaid_fees_cents: i64,
    pub siphoned_principal_cents: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeeTotals {
    pub assessed_fees_cents: i64,
    pub paid_fees_cents: i64,
    pub waived_fees_cents: i64,
    pub refunded_fees_cents: i64,
    pub unpaid_fees_cents: i64,
    pub accrued_interest_cents: i64,
    pub unpaid_interest_cents: i64,
    pub interest_adjusted_cents: i64,
    pub net_interest_cents: i64,
    pub principal_paid_cents: i64,
    pub ending_principal_cents: i64,
    pub unapplied_cash_cents: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RetroactiveInterestAudit {
    pub triggered: bool,
    pub reversed_fee_ids: Vec<String>,
    pub actual_interest_before_adjust_cents: i64,
    pub counterfactual_interest_cents: i64,
    pub phantom_interest_cents: i64,
    pub required_interest_adjustment_cents: i64,
    pub posted_interest_adjustment_cents: i64,
    pub unremediated_interest_delta_cents: i64,
    pub actual_ending_principal_cents: i64,
    pub counterfactual_ending_principal_cents: i64,
    pub ending_balance_drift_cents: i64,
    pub fully_remediated: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ServicerFeeStatement {
    pub source: String,
    pub reported_ending_principal_cents: i64,
    pub reported_total_interest_cents: i64,
    pub reported_net_fees_cents: i64,
    pub reported_interest_adjust_cents: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FeeComparisonVerdict {
    pub status: String,
    pub headline: String,
    pub ending_principal_delta_cents: Option<i64>,
    pub interest_delta_cents: Option<i64>,
    pub net_fees_delta_cents: Option<i64>,
    pub unremediated_interest_delta_cents: Option<i64>,
    pub findings: Vec<String>,
}

fn is_valid_rule_code(code: &str) -> bool {
    if code.len() < 2 || code.len() > 48 {
        return false;
    }
    let b = code.as_bytes();
    b[0].is_ascii_uppercase()
        && b[1..]
            .iter()
            .all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == b'_' || *c == b':')
}

pub fn validate_fee_rule(rule: &FeeRuleDefinition) -> Option<String> {
    if !is_valid_rule_code(&rule.code) {
        return Some(format!(
            "Invalid fee rule code \"{}\": use uppercase letters, digits, underscores, or CUSTOM:NAME.",
            rule.code
        ));
    }
    if rule.label.trim().is_empty() {
        return Some(format!("Fee rule {} requires a label.", rule.code));
    }
    if rule.policy != "PERMIT" && rule.policy != "PROHIBIT" {
        return Some(format!("Fee rule {} policy must be PERMIT or PROHIBIT.", rule.code));
    }
    let calc = &rule.calculation;
    match calc.mode.as_str() {
        "FLAT_CENTS" => {
            if calc
                .flat_cents
                .map(|v| !(0..=crate::MAX_MONETARY_CENTS).contains(&v))
                .unwrap_or(true)
            {
                return Some(format!(
                    "Fee rule {} FLAT_CENTS requires integer flatCents in 0..={}.",
                    rule.code,
                    crate::MAX_MONETARY_CENTS
                ));
            }
        }
        "PERCENT_OF_INSTALLMENT" | "PERCENT_OF_PRINCIPAL" => {
            if calc.rate_bps.map(|v| !(0..=10_000).contains(&v)).unwrap_or(true) {
                return Some(format!(
                    "Fee rule {} {} requires rateBps between 0 and 10000.",
                    rule.code, calc.mode
                ));
            }
        }
        "TIERED_BY_BALANCE" => {
            let Some(tiers) = &calc.tiers else {
                return Some(format!(
                    "Fee rule {} TIERED_BY_BALANCE requires at least one tier.",
                    rule.code
                ));
            };
            if tiers.is_empty() {
                return Some(format!(
                    "Fee rule {} TIERED_BY_BALANCE requires at least one tier.",
                    rule.code
                ));
            }
            let mut prev = -1i64;
            for t in tiers {
                if !(0..=crate::MAX_MONETARY_CENTS).contains(&t.fee_cents) {
                    return Some(format!(
                        "Fee rule {} tier requires integer feeCents in 0..={}.",
                        rule.code,
                        crate::MAX_MONETARY_CENTS
                    ));
                }
                if let Some(bound) = t.up_to_balance_cents {
                    if !(0..=crate::MAX_MONETARY_CENTS).contains(&bound) || bound <= prev {
                        return Some(format!(
                            "Fee rule {} tier bounds must strictly increase within 0..={}.",
                            rule.code,
                            crate::MAX_MONETARY_CENTS
                        ));
                    }
                    prev = bound;
                }
            }
        }
        _ => return Some(format!("Fee rule {} has unsupported calculation mode.", rule.code)),
    }
    if let Some(min_c) = calc.min_cents {
        if !(0..=crate::MAX_MONETARY_CENTS).contains(&min_c) {
            return Some(format!(
                "Fee rule {} minCents must be in 0..={}.",
                rule.code,
                crate::MAX_MONETARY_CENTS
            ));
        }
    }
    if let Some(max_c) = calc.max_cents {
        if !(0..=crate::MAX_MONETARY_CENTS).contains(&max_c) {
            return Some(format!(
                "Fee rule {} maxCents must be in 0..={}.",
                rule.code,
                crate::MAX_MONETARY_CENTS
            ));
        }
    }
    if let (Some(min_c), Some(max_c)) = (calc.min_cents, calc.max_cents) {
        if min_c > max_c {
            return Some(format!("Fee rule {} minCents cannot exceed maxCents.", rule.code));
        }
    }
    if let Some(g) = rule.grace_days {
        if !(0..=60).contains(&g) {
            return Some(format!("Fee rule {} graceDays must be 0..60.", rule.code));
        }
    }
    if let Some(m) = rule.max_occurrences_per_period {
        if m < 1 {
            return Some(format!("Fee rule {} maxOccurrencesPerPeriod must be >= 1.", rule.code));
        }
    }
    if let Some(m) = rule.max_occurrences_lifetime {
        if m < 1 {
            return Some(format!("Fee rule {} maxOccurrencesLifetime must be >= 1.", rule.code));
        }
    }
    None
}

pub fn calculate_expected_fee_cents(
    rule: &FeeRuleDefinition,
    installment_cents: i64,
    principal_cents: i64,
) -> i64 {
    let calc = &rule.calculation;
    let mut raw = match calc.mode.as_str() {
        "FLAT_CENTS" => calc.flat_cents.unwrap_or(0),
        "PERCENT_OF_INSTALLMENT" => crate::i128_to_i64_checked(
            round_rational(
                (installment_cents as i128)
                    .checked_mul(calc.rate_bps.unwrap_or(0) as i128)
                    .expect("calculate_expected_fee_cents overflow"),
                10_000,
                RoundingMode::RoundHalfEven,
            ),
            "expectedFeeCents",
        )
        .expect("calculate_expected_fee_cents overflow"),
        "PERCENT_OF_PRINCIPAL" => crate::i128_to_i64_checked(
            round_rational(
                (principal_cents as i128)
                    .checked_mul(calc.rate_bps.unwrap_or(0) as i128)
                    .expect("calculate_expected_fee_cents overflow"),
                10_000,
                RoundingMode::RoundHalfEven,
            ),
            "expectedFeeCents",
        )
        .expect("calculate_expected_fee_cents overflow"),
        "TIERED_BY_BALANCE" => {
            let tiers = calc.tiers.as_deref().unwrap_or(&[]);
            tiers
                .iter()
                .find(|t| t.up_to_balance_cents.map(|b| principal_cents <= b).unwrap_or(true))
                .or_else(|| tiers.last())
                .map(|t| t.fee_cents)
                .unwrap_or(0)
        }
        _ => 0,
    };
    if let Some(min_c) = calc.min_cents {
        if raw < min_c {
            raw = min_c;
        }
    }
    if let Some(max_c) = calc.max_cents {
        if raw > max_c {
            raw = max_c;
        }
    }
    raw
}

#[allow(clippy::too_many_arguments)]
fn fail_value(
    status: &str,
    code: &str,
    at: usize,
    message: String,
    event_id: Option<&str>,
    fee_code: Option<&str>,
    expected_cap_cents: Option<i64>,
    attempted_cents: Option<i64>,
) -> Value {
    let mut obj = serde_json::Map::new();
    obj.insert("version".into(), json!(FEE_LEDGER_VERSION));
    obj.insert("status".into(), json!(status));
    obj.insert("code".into(), json!(code));
    obj.insert("at".into(), json!(at));
    obj.insert("message".into(), json!(message));
    if let Some(e) = event_id {
        obj.insert("eventId".into(), json!(e));
    }
    if let Some(f) = fee_code {
        obj.insert("feeCode".into(), json!(f));
    }
    if let Some(c) = expected_cap_cents {
        obj.insert("expectedCapCents".into(), json!(c));
    }
    if let Some(a) = attempted_cents {
        obj.insert("attemptedCents".into(), json!(a));
    }
    Value::Object(obj)
}

struct SinglePassOutcome {
    regular_payment_cents: i64,
    steps: Vec<FeeLedgerStep>,
    fees: Vec<FeeInstance>,
    totals: FeeTotals,
    reversed_fee_ids: Vec<String>,
    cash_refunded_fees_cents: i64,
}

fn run_single_pass(
    input: &FeeLedgerInput,
    rule_map: &HashMap<String, FeeRuleDefinition>,
) -> Result<SinglePassOutcome, Value> {
    let contract = &input.contract;
    let start_ymd = Ymd::parse(&contract.start_date).unwrap();
    let rate_m = resolve_rate_millionths(contract.annual_rate_bps, contract.annual_rate_pct).unwrap_or(0);
    let regular_payment_cents =
        try_level_payment_cents_millionths(contract.principal_cents, rate_m, contract.term_months).unwrap_or(0);
    // Issue #273: Exact scheduled maturity obligation (may exceed `regular_payment_cents` by rounding remainder).
    let final_scheduled_payment_cents = {
        let mut bal = contract.principal_cents;
        let mut final_pmt = regular_payment_cents;
        for p in 1..=contract.term_months {
            let int_c = try_monthly_interest_cents_millionths(bal, rate_m).unwrap_or(0);
            if p == contract.term_months {
                final_pmt = bal.saturating_add(int_c);
            } else {
                let prin = (regular_payment_cents - int_c).max(0).min(bal);
                bal -= prin;
            }
        }
        final_pmt
    };

    let mut principal_cents = contract.principal_cents;
    let mut accrued_interest_total = 0i64;
    let mut unpaid_interest_cents = 0i64;
    let mut unapplied_cash_total = 0i64;
    let mut interest_adjusted_total = 0i64;
    let mut principal_paid_total = 0i64;
    let mut assessed_fees_total = 0i64;
    let mut paid_fees_total = 0i64;
    let mut waived_fees_total = 0i64;
    let mut refunded_fees_total = 0i64;
    let mut cash_refunded_fees_total = 0i64;

    let mut fee_order: Vec<FeeInstance> = Vec::new();
    let mut fee_index: HashMap<String, usize> = HashMap::new();
    let mut reversed_fee_ids: Vec<String> = Vec::new();
    let mut reversed_set: HashSet<String> = HashSet::new();

    let mut per_period_count: HashMap<(u32, String), i64> = HashMap::new();
    let mut lifetime_count: HashMap<String, i64> = HashMap::new();

    let mut accrued_up_to_period: u32 = 0;
    let mut period_tender_events: HashMap<u32, Vec<(Ymd, i64, i64)>> = HashMap::new();
    let mut period_qualifying_payments: HashMap<u32, Vec<(Ymd, i64, bool)>> = HashMap::new();
    let mut period_opening_debt: HashMap<u32, i64> = HashMap::new();
    let mut debt_cleared_date: Option<Ymd> = None;

    let mut steps: Vec<FeeLedgerStep> = Vec::new();

    let checked_add_ev = |a: i64, b: i64, at: usize, eid: Option<&str>, label: &str| -> Result<i64, Value> {
        a.checked_add(b).ok_or_else(|| {
            fail_value(
                "INVALID_INPUT",
                "CONTRACT",
                at,
                format!("{} overflows signed 64-bit integer bounds.", label),
                eid,
                None,
                None,
                None,
            )
        })
    };
    let total_unpaid = |fees: &[FeeInstance], at: usize, eid: Option<&str>| -> Result<i64, Value> {
        let mut acc = 0i64;
        for f in fees {
            acc = checked_add_ev(acc, f.remaining_unpaid_cents, at, eid, "unpaidFeesCents")?;
        }
        Ok(acc)
    };
    let interest_bearing_unpaid = |fees: &[FeeInstance], at: usize, eid: Option<&str>| -> Result<i64, Value> {
        let mut acc = 0i64;
        for f in fees {
            if f.accrues_interest && !f.capitalizes_to_principal {
                acc = checked_add_ev(acc, f.remaining_unpaid_cents, at, eid, "interestBearingFeesCents")?;
            }
        }
        Ok(acc)
    };
    let accrue_through = |target_period: u32,
                          accrued_up_to: &mut u32,
                          prin: i64,
                          fees: &[FeeInstance],
                          accrued_tot: &mut i64,
                          unpaid_int: &mut i64,
                          at: usize,
                          eid: Option<&str>|
     -> Result<i64, Value> {
        let target = target_period.min(contract.term_months);
        let mut newly_accrued = 0i64;
        while *accrued_up_to < target {
            *accrued_up_to += 1;
            let ib_unpaid = interest_bearing_unpaid(fees, at, eid)?;
            if prin <= 0 && ib_unpaid <= 0 {
                continue;
            }
            let base = checked_add_ev(prin, ib_unpaid, at, eid, "accrualBaseCents")?;
            if base > crate::MAX_MONETARY_CENTS {
                return Err(fail_value(
                    "INVALID_INPUT",
                    "CONTRACT",
                    at,
                    format!("Accrual base exceeds {}.", crate::MAX_MONETARY_CENTS),
                    eid,
                    None,
                    None,
                    None,
                ));
            }
            let int_c = try_monthly_interest_cents_millionths(base, rate_m).map_err(|msg| {
                fail_value("INVALID_INPUT", "CONTRACT", at, msg, eid, None, None, None)
            })?;
            *accrued_tot = checked_add_ev(*accrued_tot, int_c, at, eid, "accruedInterestCents")?;
            *unpaid_int = checked_add_ev(*unpaid_int, int_c, at, eid, "unpaidInterestCents")?;
            newly_accrued = checked_add_ev(newly_accrued, int_c, at, eid, "newlyAccruedInterestCents")?;
        }
        Ok(newly_accrued)
    };

    for ev in &input.events {
        // Accrue any missed prior billing periods before applying events in a later period
        let ev_period = match ev {
            FeeLedgerEvent::Payment { period, .. }
            | FeeLedgerEvent::FeeAssess { period, .. }
            | FeeLedgerEvent::FeeWaive { period, .. }
            | FeeLedgerEvent::FeeRefund { period, .. }
            | FeeLedgerEvent::InterestAdjust { period, .. } => *period,
        };
        if ev_period > 1 {
            let newly = accrue_through(
                ev_period - 1,
                &mut accrued_up_to_period,
                principal_cents,
                &fee_order,
                &mut accrued_interest_total,
                &mut unpaid_interest_cents,
                ev.sequence(),
                Some(ev.id()),
            )?;
            if newly > 0 {
                debt_cleared_date = None;
            }
        }
        let opening_principal = principal_cents;
        match ev {
            FeeLedgerEvent::FeeAssess {
                id,
                sequence,
                effective_date,
                period,
                fee_code,
                amount_cents,
                channel,
                ..
            } => {
                let at = *sequence;
                let Some(rule) = rule_map.get(fee_code) else {
                    return Err(fail_value(
                        "UNSUPPORTED",
                        "UNKNOWN_FEE_CODE",
                        at,
                        format!("Unknown fee code \"{}\" at event {}.", fee_code, id),
                        Some(id),
                        Some(fee_code),
                        None,
                        None,
                    ));
                };
                if rule.policy == "PROHIBIT" {
                    return Err(fail_value(
                        "RULE_VIOLATION",
                        "FEE_PROHIBITED",
                        at,
                        format!("{} ({}) is prohibited by contract policy.", rule.label, rule.code),
                        Some(id),
                        Some(&rule.code),
                        None,
                        Some(*amount_cents),
                    ));
                }
                if let (Some(ch), Some(exempt)) = (channel, &rule.exempt_channels) {
                    if exempt.iter().any(|e| e == ch) {
                        return Err(fail_value(
                            "RULE_VIOLATION",
                            "EXEMPT_CHANNEL_FEE",
                            at,
                            format!("{} cannot be assessed on exempt payment channel {}.", rule.label, ch),
                            Some(id),
                            Some(&rule.code),
                            None,
                            Some(*amount_cents),
                        ));
                    }
                }
                let due_opt = if *period >= 1 && (rule.grace_days.is_some() || rule.anti_pyramiding == Some(true)) {
                    Some(
                        start_ymd
                            .try_add_months(*period as i32, Some(1))
                            .filter(|d| (0..=9999).contains(&d.year))
                            .ok_or_else(|| {
                                fail_value(
                                    "INVALID_INPUT",
                                    "CONTRACT",
                                    at,
                                    format!(
                                        "Due date for period {} exceeds supported 4-digit ISO year range 0000..=9999.",
                                        period
                                    ),
                                    Some(id),
                                    Some(&rule.code),
                                    None,
                                    None,
                                )
                            })?,
                    )
                } else {
                    None
                };
                // Issue #273: At maturity, require the full final obligation rather than `regular_payment_cents`.
                let required_on_time = if *period == contract.term_months {
                    period_opening_debt
                        .get(period)
                        .copied()
                        .unwrap_or(final_scheduled_payment_cents)
                } else {
                    regular_payment_cents
                };
                let required_for_pyramiding = if *period == contract.term_months {
                    period_opening_debt
                        .get(period)
                        .copied()
                        .unwrap_or(final_scheduled_payment_cents)
                } else {
                    period_opening_debt
                        .get(period)
                        .copied()
                        .map_or(regular_payment_cents, |d| regular_payment_cents.min(d))
                };
                if let Some(grace) = rule.grace_days {
                    if let Some(due) = due_opt {
                        let eff = Ymd::parse(effective_date).unwrap();
                        let days_past = due.days_between(eff);
                        let in_grace = if grace > 0 { days_past <= grace } else { days_past < 0 };
                        if in_grace {
                            return Err(fail_value(
                                "RULE_VIOLATION",
                                "GRACE_PERIOD_ACTIVE",
                                at,
                                format!(
                                    "{} assessed {} days past {}; contract requires a {}-day grace period (fee permitted after day {}).",
                                    rule.label, days_past, due, grace, grace
                                ),
                                Some(id),
                                Some(&rule.code),
                                None,
                                Some(*amount_cents),
                            ));
                        }
                        let cutoff = due.add_days(grace.max(0));
                        let qualifying_on_time: i64 = period_qualifying_payments
                            .get(period)
                            .map(|list| {
                                list.iter()
                                    .filter(|(pd, _, _)| *pd <= cutoff)
                                    .map(|(_, amt, _)| *amt)
                                    .fold(0i64, i64::saturating_add)
                            })
                            .unwrap_or(0);
                        let cleared_on_time = period_qualifying_payments
                            .get(period)
                            .is_some_and(|list| {
                                list.iter()
                                    .any(|&(pd, _, cleared)| pd <= cutoff && cleared)
                            })
                            || debt_cleared_date.is_some_and(|d| d <= cutoff);
                        let paid_full_on_time =
                            (required_on_time > 0 && qualifying_on_time >= required_on_time)
                                || cleared_on_time;
                        if paid_full_on_time {
                            return Err(fail_value(
                                "RULE_VIOLATION",
                                "GRACE_PERIOD_ACTIVE",
                                at,
                                format!(
                                    "{} assessed on period {} even though the installment was already paid on time.",
                                    rule.label, period
                                ),
                                Some(id),
                                Some(&rule.code),
                                None,
                                Some(*amount_cents),
                            ));
                        }
                    }
                }
                if rule.anti_pyramiding == Some(true) {
                    // Issue #274: Evaluate anti-pyramiding strictly on payments dated on or before
                    // the grace cutoff so late payments never get misattributed to prior fees.
                    let cutoff_opt = due_opt.map(|due| due.add_days(rule.grace_days.unwrap_or(0).max(0)));
                    let (paid_tender_on_time, siphoned_on_time) = period_tender_events
                        .get(period)
                        .map(|list| {
                            list.iter()
                                .filter(|(pd, _, _)| cutoff_opt.is_none_or(|c| *pd <= c))
                                .fold((0i64, 0i64), |(pt, sp), &(_, amt, sf)| {
                                    (pt.saturating_add(amt), sp.saturating_add(sf))
                                })
                        })
                        .unwrap_or((0, 0));
                    let qualifying_on_time: i64 = period_qualifying_payments
                        .get(period)
                        .map(|list| {
                            list.iter()
                                .filter(|(pd, _, _)| cutoff_opt.is_none_or(|c| *pd <= c))
                                .map(|(_, amt, _)| *amt)
                                .fold(0i64, i64::saturating_add)
                        })
                        .unwrap_or(0);
                    if required_for_pyramiding > 0
                        && paid_tender_on_time >= required_for_pyramiding
                        && siphoned_on_time > 0
                        && qualifying_on_time < required_for_pyramiding
                        && qualifying_on_time.saturating_add(siphoned_on_time) >= required_for_pyramiding
                    {
                        return Err(fail_value(
                            "RULE_VIOLATION",
                            "FEE_PYRAMIDING",
                            at,
                            format!(
                                "Illegal fee pyramiding blocked on period {}: borrower tendered full installment ({}¢), shortfall was caused solely by prior unpaid fees ({}¢).",
                                period, paid_tender_on_time, siphoned_on_time
                            ),
                            Some(id),
                            Some(&rule.code),
                            None,
                            Some(*amount_cents),
                        ));
                    }
                }
                let p_key = (*period, rule.code.clone());
                let p_cnt = *per_period_count.get(&p_key).unwrap_or(&0);
                if let Some(cap) = rule.max_occurrences_per_period {
                    if p_cnt >= cap {
                        return Err(fail_value(
                            "RULE_VIOLATION",
                            "PERIOD_LIMIT_EXCEEDED",
                            at,
                            format!(
                                "{} exceeds per-period cap ({}) in period {} (blocks duplicate / re-presented charges).",
                                rule.label, cap, period
                            ),
                            Some(id),
                            Some(&rule.code),
                            None,
                            Some(*amount_cents),
                        ));
                    }
                }
                let l_cnt = *lifetime_count.get(&rule.code).unwrap_or(&0);
                if let Some(cap) = rule.max_occurrences_lifetime {
                    if l_cnt >= cap {
                        return Err(fail_value(
                            "RULE_VIOLATION",
                            "LIFETIME_LIMIT_EXCEEDED",
                            at,
                            format!("{} exceeds lifetime occurrence limit ({}).", rule.label, cap),
                            Some(id),
                            Some(&rule.code),
                            None,
                            Some(*amount_cents),
                        ));
                    }
                }

                let expected_cap = calculate_expected_fee_cents(rule, regular_payment_cents, principal_cents);
                if *amount_cents > expected_cap {
                    return Err(fail_value(
                        "RULE_VIOLATION",
                        "FEE_EXCEEDS_CAP",
                        at,
                        format!(
                            "{} amount ({}¢) exceeds contract formula cap ({}¢).",
                            rule.label, amount_cents, expected_cap
                        ),
                        Some(id),
                        Some(&rule.code),
                        Some(expected_cap),
                        Some(*amount_cents),
                    ));
                }

                per_period_count.insert(p_key, p_cnt + 1);
                lifetime_count.insert(rule.code.clone(), l_cnt + 1);
                assessed_fees_total = checked_add_ev(assessed_fees_total, *amount_cents, at, Some(id), "assessedFeesCents")?;
                if rule.capitalizes_to_principal {
                    let next_p = checked_add_ev(principal_cents, *amount_cents, at, Some(id), "principalCents")?;
                    if next_p > crate::MAX_MONETARY_CENTS {
                        return Err(fail_value(
                            "INVALID_INPUT",
                            "CONTRACT",
                            at,
                            format!("Capitalized principal exceeds {}.", crate::MAX_MONETARY_CENTS),
                            Some(id),
                            None,
                            None,
                            None,
                        ));
                    }
                    principal_cents = next_p;
                    if principal_cents > 0 {
                        debt_cleared_date = None;
                    }
                }

                let inst = FeeInstance {
                    fee_id: id.clone(),
                    fee_code: rule.code.clone(),
                    label: rule.label.clone(),
                    category: rule.category.clone(),
                    period: *period,
                    assessed_date: effective_date.clone(),
                    assessed_cents: *amount_cents,
                    expected_cap_cents: expected_cap,
                    capitalizes_to_principal: rule.capitalizes_to_principal,
                    accrues_interest: rule.accrues_interest,
                    paid_cents: 0,
                    waived_cents: 0,
                    refunded_cents: 0,
                    remaining_unpaid_cents: if rule.capitalizes_to_principal { 0 } else { *amount_cents },
                    reversed_date: None,
                    refund_mode: None,
                };
                fee_index.insert(id.clone(), fee_order.len());
                fee_order.push(inst);

                steps.push(FeeLedgerStep {
                    sequence: at,
                    event_id: id.clone(),
                    effective_date: effective_date.clone(),
                    period: *period,
                    event_type: "fee_assess".into(),
                    summary: if rule.capitalizes_to_principal {
                        format!(
                            "Assessed & capitalized {} ({}¢ added to principal)",
                            rule.label, amount_cents
                        )
                    } else {
                        format!(
                            "Assessed {} ({}¢ added to unpaid fee ledger)",
                            rule.label, amount_cents
                        )
                    },
                    opening_principal_cents: opening_principal,
                    accrued_interest_cents: 0,
                    allocated_interest_cents: 0,
                    allocated_fees_cents: 0,
                    allocated_principal_cents: 0,
                    fee_delta_cents: *amount_cents,
                    interest_adjust_cents: 0,
                    closing_principal_cents: principal_cents,
                    closing_unpaid_fees_cents: total_unpaid(&fee_order, at, Some(id))?,
                    siphoned_principal_cents: 0,
                });
            }
            FeeLedgerEvent::Payment {
                id,
                sequence,
                effective_date,
                period,
                amount_cents,
                ..
            } => {
                let at = *sequence;
                let accrued_now = accrue_through(
                    *period,
                    &mut accrued_up_to_period,
                    principal_cents,
                    &fee_order,
                    &mut accrued_interest_total,
                    &mut unpaid_interest_cents,
                    at,
                    Some(id),
                )?;
                if accrued_now > 0 {
                    debt_cleared_date = None;
                }
                if !period_opening_debt.contains_key(period) {
                    let open_debt = principal_cents.saturating_add(unpaid_interest_cents);
                    period_opening_debt.insert(*period, open_debt);
                }

                let mut cash_rem = *amount_cents;
                let mut alloc_int = 0i64;
                let mut alloc_fees = 0i64;
                let mut alloc_prin = 0i64;
                let mut prior_fees_paid = 0i64;

                let pay_interest = |cash: &mut i64, irem: &mut i64, aint: &mut i64| {
                    let pay = (*cash).min(*irem);
                    *aint += pay;
                    *irem -= pay;
                    *cash -= pay;
                };
                let pay_fees = |cash: &mut i64,
                                fees: &mut [FeeInstance],
                                afees: &mut i64,
                                paid_tot: &mut i64,
                                prior_paid: &mut i64| -> Result<(), Value> {
                    for f in fees.iter_mut() {
                        if *cash <= 0 {
                            break;
                        }
                        if f.remaining_unpaid_cents <= 0 {
                            continue;
                        }
                        let pay = (*cash).min(f.remaining_unpaid_cents);
                        f.paid_cents = checked_add_ev(f.paid_cents, pay, at, Some(id), "paidFeesCents")?;
                        f.remaining_unpaid_cents -= pay;
                        *afees = checked_add_ev(*afees, pay, at, Some(id), "allocatedFeesCents")?;
                        *paid_tot = checked_add_ev(*paid_tot, pay, at, Some(id), "paidFeesTotalCents")?;
                        *cash -= pay;
                        if f.period < *period {
                            *prior_paid = checked_add_ev(*prior_paid, pay, at, Some(id), "priorFeesPaidCents")?;
                        }
                    }
                    Ok(())
                };
                let pay_principal = |cash: &mut i64,
                                     prin: &mut i64,
                                     aprin: &mut i64,
                                     prin_tot: &mut i64,
                                     cap: Option<i64>| -> Result<(), Value> {
                    let limit = match cap {
                        None => *prin,
                        Some(c) => (*prin).min(c.max(0)),
                    };
                    let pay = (*cash).min(limit);
                    *aprin = checked_add_ev(*aprin, pay, at, Some(id), "allocatedPrincipalCents")?;
                    *prin -= pay;
                    *prin_tot = checked_add_ev(*prin_tot, pay, at, Some(id), "principalPaidTotalCents")?;
                    *cash -= pay;
                    Ok(())
                };

                match contract.waterfall.as_str() {
                    "INTEREST_FEES_PRINCIPAL" => {
                        pay_interest(&mut cash_rem, &mut unpaid_interest_cents, &mut alloc_int);
                        pay_fees(&mut cash_rem, &mut fee_order, &mut alloc_fees, &mut paid_fees_total, &mut prior_fees_paid)?;
                        pay_principal(&mut cash_rem, &mut principal_cents, &mut alloc_prin, &mut principal_paid_total, None)?;
                    }
                    "FEES_INTEREST_PRINCIPAL" => {
                        pay_fees(&mut cash_rem, &mut fee_order, &mut alloc_fees, &mut paid_fees_total, &mut prior_fees_paid)?;
                        pay_interest(&mut cash_rem, &mut unpaid_interest_cents, &mut alloc_int);
                        pay_principal(&mut cash_rem, &mut principal_cents, &mut alloc_prin, &mut principal_paid_total, None)?;
                    }
                    _ => {
                        pay_interest(&mut cash_rem, &mut unpaid_interest_cents, &mut alloc_int);
                        let sched_p = (regular_payment_cents - alloc_int).max(0);
                        pay_principal(&mut cash_rem, &mut principal_cents, &mut alloc_prin, &mut principal_paid_total, Some(sched_p))?;
                        pay_fees(&mut cash_rem, &mut fee_order, &mut alloc_fees, &mut paid_fees_total, &mut prior_fees_paid)?;
                        pay_principal(&mut cash_rem, &mut principal_cents, &mut alloc_prin, &mut principal_paid_total, None)?;
                    }
                }

                if cash_rem > 0 {
                    unapplied_cash_total =
                        checked_add_ev(unapplied_cash_total, cash_rem, at, Some(id), "unappliedCashCents")?;
                }
                let eff_ymd = Ymd::parse(effective_date).unwrap();
                period_tender_events
                    .entry(*period)
                    .or_default()
                    .push((eff_ymd, *amount_cents, prior_fees_paid));
                let qualifying_amt =
                    checked_add_ev(alloc_int, alloc_prin, at, Some(id), "qualifyingPaymentCents")?;
                let cleared_debt = principal_cents == 0 && unpaid_interest_cents == 0;
                if cleared_debt {
                    debt_cleared_date = debt_cleared_date.or(Some(eff_ymd));
                } else {
                    debt_cleared_date = None;
                }
                if qualifying_amt > 0 || cleared_debt {
                    period_qualifying_payments
                        .entry(*period)
                        .or_default()
                        .push((eff_ymd, qualifying_amt, cleared_debt));
                }

                let scheduled_principal = opening_principal
                    .min(((*amount_cents).min(regular_payment_cents) - alloc_int).max(0));
                let siphoned = (scheduled_principal - alloc_prin).max(0);

                steps.push(FeeLedgerStep {
                    sequence: at,
                    event_id: id.clone(),
                    effective_date: effective_date.clone(),
                    period: *period,
                    event_type: "payment".into(),
                    summary: if alloc_fees > 0 {
                        format!(
                            "Payment {}¢ ({}): {}¢ interest, {}¢ fees, {}¢ principal",
                            amount_cents, contract.waterfall, alloc_int, alloc_fees, alloc_prin
                        )
                    } else {
                        format!(
                            "Payment {}¢: {}¢ interest, {}¢ principal",
                            amount_cents, alloc_int, alloc_prin
                        )
                    },
                    opening_principal_cents: opening_principal,
                    accrued_interest_cents: accrued_now,
                    allocated_interest_cents: alloc_int,
                    allocated_fees_cents: alloc_fees,
                    allocated_principal_cents: alloc_prin,
                    fee_delta_cents: -alloc_fees,
                    interest_adjust_cents: 0,
                    closing_principal_cents: principal_cents,
                    closing_unpaid_fees_cents: total_unpaid(&fee_order, at, Some(id))?,
                    siphoned_principal_cents: siphoned,
                });
            }
            FeeLedgerEvent::FeeWaive {
                id,
                sequence,
                effective_date,
                period,
                fee_id,
                amount_cents,
                ..
            } => {
                let at = *sequence;
                let Some(&idx) = fee_index.get(fee_id) else {
                    return Err(fail_value(
                        "INVALID_INPUT",
                        "UNKNOWN_FEE_REF",
                        at,
                        format!("fee_waive references unknown feeId \"{}\".", fee_id),
                        Some(id),
                        None,
                        None,
                        None,
                    ));
                };
                let target_label;
                let target_fee_id;
                {
                    let target = &mut fee_order[idx];
                    target_label = target.label.clone();
                    target_fee_id = target.fee_id.clone();
                    if target.capitalizes_to_principal {
                        let rem_cap = target.assessed_cents - target.waived_cents - target.refunded_cents;
                        if *amount_cents > rem_cap {
                            return Err(fail_value(
                                "RULE_VIOLATION",
                                "WAIVER_EXCEEDS_UNPAID",
                                at,
                                format!(
                                    "Cannot waive {}¢ on capitalized fee {}; only {}¢ remains unreversed.",
                                    amount_cents, target.fee_id, rem_cap
                                ),
                                Some(id),
                                Some(&target.fee_code),
                                Some(rem_cap),
                                Some(*amount_cents),
                            ));
                        }
                        if *amount_cents > principal_cents {
                            return Err(fail_value(
                                "RULE_VIOLATION",
                                "NEGATIVE_BALANCE",
                                at,
                                "Waiver exceeds remaining principal balance.".into(),
                                Some(id),
                                None,
                                None,
                                None,
                            ));
                        }
                        target.waived_cents = checked_add_ev(target.waived_cents, *amount_cents, at, Some(id), "waivedFeesCents")?;
                        waived_fees_total = checked_add_ev(waived_fees_total, *amount_cents, at, Some(id), "waivedFeesTotalCents")?;
                        principal_cents -= *amount_cents;
                        if *period > target.period {
                            target.reversed_date = Some(effective_date.clone());
                            if reversed_set.insert(target.fee_id.clone()) {
                                reversed_fee_ids.push(target.fee_id.clone());
                            }
                        }
                    } else {
                        if *amount_cents > target.remaining_unpaid_cents {
                            return Err(fail_value(
                                "RULE_VIOLATION",
                                "WAIVER_EXCEEDS_UNPAID",
                                at,
                                format!(
                                    "Cannot waive {}¢ on {}: only {}¢ is unpaid ({}¢ already collected — use fee_refund to return paid cash).",
                                    amount_cents, target.fee_id, target.remaining_unpaid_cents, target.paid_cents
                                ),
                                Some(id),
                                Some(&target.fee_code),
                                Some(target.remaining_unpaid_cents),
                                Some(*amount_cents),
                            ));
                        }
                        target.waived_cents = checked_add_ev(target.waived_cents, *amount_cents, at, Some(id), "waivedFeesCents")?;
                        target.remaining_unpaid_cents -= *amount_cents;
                        waived_fees_total = checked_add_ev(waived_fees_total, *amount_cents, at, Some(id), "waivedFeesTotalCents")?;
                    }
                }
                steps.push(FeeLedgerStep {
                    sequence: at,
                    event_id: id.clone(),
                    effective_date: effective_date.clone(),
                    period: *period,
                    event_type: "fee_waive".into(),
                    summary: format!(
                        "Forgave/waived {}¢ of {} ({})",
                        amount_cents, target_label, target_fee_id
                    ),
                    opening_principal_cents: opening_principal,
                    accrued_interest_cents: 0,
                    allocated_interest_cents: 0,
                    allocated_fees_cents: 0,
                    allocated_principal_cents: 0,
                    fee_delta_cents: -*amount_cents,
                    interest_adjust_cents: 0,
                    closing_principal_cents: principal_cents,
                    closing_unpaid_fees_cents: total_unpaid(&fee_order, at, Some(id))?,
                    siphoned_principal_cents: 0,
                });
            }
            FeeLedgerEvent::FeeRefund {
                id,
                sequence,
                effective_date,
                period,
                fee_id,
                amount_cents,
                mode,
                ..
            } => {
                let at = *sequence;
                let Some(&idx) = fee_index.get(fee_id) else {
                    return Err(fail_value(
                        "INVALID_INPUT",
                        "UNKNOWN_FEE_REF",
                        at,
                        format!("fee_refund references unknown feeId \"{}\".", fee_id),
                        Some(id),
                        None,
                        None,
                        None,
                    ));
                };
                let target_label;
                let target_fee_id;
                {
                    let target = &mut fee_order[idx];
                    target_label = target.label.clone();
                    target_fee_id = target.fee_id.clone();
                    let pool = (if target.capitalizes_to_principal {
                        target.assessed_cents - target.waived_cents
                    } else {
                        target.paid_cents
                    }) - target.refunded_cents;
                    if *amount_cents > pool {
                        return Err(fail_value(
                            "RULE_VIOLATION",
                            "REFUND_EXCEEDS_PAID",
                            at,
                            format!(
                                "Cannot refund {}¢ on {}; refundable paid/capitalized balance is {}¢.",
                                amount_cents, target.fee_id, pool
                            ),
                            Some(id),
                            Some(&target.fee_code),
                            Some(pool),
                            Some(*amount_cents),
                        ));
                    }
                    target.refunded_cents = checked_add_ev(target.refunded_cents, *amount_cents, at, Some(id), "refundedFeesCents")?;
                    target.reversed_date = Some(effective_date.clone());
                    target.refund_mode = Some(mode.clone());
                    refunded_fees_total = checked_add_ev(refunded_fees_total, *amount_cents, at, Some(id), "refundedFeesTotalCents")?;
                    if mode == "CASH_REFUND" {
                        cash_refunded_fees_total = checked_add_ev(cash_refunded_fees_total, *amount_cents, at, Some(id), "cashRefundedFeesTotalCents")?;
                    }
                    if reversed_set.insert(target.fee_id.clone()) {
                        reversed_fee_ids.push(target.fee_id.clone());
                    }
                }
                let mut principal_credit = 0i64;
                if mode == "CREDIT_TO_PRINCIPAL" || mode == "BACKDATED_REVERSAL" {
                    if *amount_cents > principal_cents {
                        return Err(fail_value(
                            "RULE_VIOLATION",
                            "NEGATIVE_BALANCE",
                            at,
                            format!("Fee refund credit ({}¢) exceeds remaining principal.", amount_cents),
                            Some(id),
                            None,
                            None,
                            None,
                        ));
                    }
                    principal_credit = *amount_cents;
                    principal_cents -= principal_credit;
                }
                steps.push(FeeLedgerStep {
                    sequence: at,
                    event_id: id.clone(),
                    effective_date: effective_date.clone(),
                    period: *period,
                    event_type: "fee_refund".into(),
                    summary: if mode == "CASH_REFUND" {
                        format!(
                            "Refunded {}¢ cash for {} ({})",
                            amount_cents, target_label, target_fee_id
                        )
                    } else {
                        format!(
                            "Refunded {}¢ for {} ({}) credited to principal",
                            amount_cents, target_label, target_fee_id
                        )
                    },
                    opening_principal_cents: opening_principal,
                    accrued_interest_cents: 0,
                    allocated_interest_cents: 0,
                    allocated_fees_cents: 0,
                    allocated_principal_cents: principal_credit,
                    fee_delta_cents: -*amount_cents,
                    interest_adjust_cents: 0,
                    closing_principal_cents: principal_cents,
                    closing_unpaid_fees_cents: total_unpaid(&fee_order, at, Some(id))?,
                    siphoned_principal_cents: 0,
                });
            }
            FeeLedgerEvent::InterestAdjust {
                id,
                sequence,
                effective_date,
                period,
                amount_cents,
                reason,
                ..
            } => {
                let at = *sequence;
                interest_adjusted_total = checked_add_ev(interest_adjusted_total, *amount_cents, at, Some(id), "interestAdjustedCents")?;
                let next_p = checked_add_ev(principal_cents, *amount_cents, at, Some(id), "principalCents")?;
                if next_p < 0 {
                    return Err(fail_value(
                        "RULE_VIOLATION",
                        "NEGATIVE_BALANCE",
                        at,
                        "Interest adjustment credit exceeds remaining principal.".into(),
                        Some(id),
                        None,
                        None,
                        None,
                    ));
                }
                if next_p > crate::MAX_MONETARY_CENTS {
                    return Err(fail_value(
                        "INVALID_INPUT",
                        "CONTRACT",
                        at,
                        format!("Adjusted principal exceeds {}.", crate::MAX_MONETARY_CENTS),
                        Some(id),
                        None,
                        None,
                        None,
                    ));
                }
                principal_cents = next_p;
                if principal_cents == 0 && unpaid_interest_cents == 0 {
                    debt_cleared_date = debt_cleared_date.or_else(|| Ymd::parse(effective_date));
                } else {
                    debt_cleared_date = None;
                }
                steps.push(FeeLedgerStep {
                    sequence: at,
                    event_id: id.clone(),
                    effective_date: effective_date.clone(),
                    period: *period,
                    event_type: "interest_adjust".into(),
                    summary: if *amount_cents < 0 {
                        format!("Interest credit {}¢ ({})", amount_cents, reason)
                    } else {
                        format!("Interest debit +{}¢ ({})", amount_cents, reason)
                    },
                    opening_principal_cents: opening_principal,
                    accrued_interest_cents: 0,
                    allocated_interest_cents: 0,
                    allocated_fees_cents: 0,
                    allocated_principal_cents: if *amount_cents < 0 { -*amount_cents } else { 0 },
                    fee_delta_cents: 0,
                    interest_adjust_cents: *amount_cents,
                    closing_principal_cents: principal_cents,
                    closing_unpaid_fees_cents: total_unpaid(&fee_order, at, Some(id))?,
                    siphoned_principal_cents: 0,
                });
            }
        }
    }

    // Accrue any remaining full monthly periods due on or before `asOf` (e.g. missed/no-payment months)
    if let Some(as_of_ymd) = Ymd::parse(&input.as_of) {
        let mut periods_due_as_of = 0u32;
        for p in 1..=contract.term_months {
            if let Some(due) = start_ymd.try_add_months(p as i32, Some(1)) {
                if due <= as_of_ymd {
                    periods_due_as_of = p;
                } else {
                    break;
                }
            } else {
                break;
            }
        }
        let _ = accrue_through(
            periods_due_as_of,
            &mut accrued_up_to_period,
            principal_cents,
            &fee_order,
            &mut accrued_interest_total,
            &mut unpaid_interest_cents,
            0,
            None,
        )?;
    }

    let unpaid_fees_cents = total_unpaid(&fee_order, 0, None)?;
    let net_interest_cents = checked_add_ev(accrued_interest_total, interest_adjusted_total, 0, None, "netInterestCents")?;
    Ok(SinglePassOutcome {
        regular_payment_cents,
        steps,
        totals: FeeTotals {
            assessed_fees_cents: assessed_fees_total,
            paid_fees_cents: paid_fees_total,
            waived_fees_cents: waived_fees_total,
            refunded_fees_cents: refunded_fees_total,
            unpaid_fees_cents,
            accrued_interest_cents: accrued_interest_total,
            unpaid_interest_cents,
            interest_adjusted_cents: interest_adjusted_total,
            net_interest_cents,
            principal_paid_cents: principal_paid_total,
            ending_principal_cents: principal_cents,
            unapplied_cash_cents: unapplied_cash_total,
        },
        fees: fee_order,
        reversed_fee_ids,
        cash_refunded_fees_cents: cash_refunded_fees_total,
    })
}

pub fn replay_fee_ledger(input: &FeeLedgerInput) -> Value {
    if input.version != FEE_LEDGER_VERSION {
        return fail_value(
            "UNSUPPORTED",
            "LOG_VERSION",
            0,
            format!("Unsupported version \"{}\"; expected {}.", input.version, FEE_LEDGER_VERSION),
            None,
            None,
            None,
            None,
        );
    }
    let c = &input.contract;
    let Some(start_ymd) = Ymd::parse(&c.start_date) else {
        return fail_value(
            "INVALID_INPUT",
            "CONTRACT",
            0,
            "Contract terms are outside valid integer bounds or startDate is not YYYY-MM-01.".into(),
            None,
            None,
            None,
            None,
        );
    };
    let rate_m_res = resolve_rate_millionths(c.annual_rate_bps, c.annual_rate_pct);
    if let Err(why) = &rate_m_res {
        return fail_value("INVALID_INPUT", "CONTRACT", 0, why.clone(), None, None, None, None);
    }
    if !c.start_date.ends_with("-01")
        || !(10_000..=100_000_000).contains(&c.principal_cents)
        || rate_m_res.map(|rm| !(0..=360_000).contains(&rm)).unwrap_or(true)
        || !(1..=60).contains(&c.term_months)
    {
        return fail_value(
            "INVALID_INPUT",
            "CONTRACT",
            0,
            "Contract terms are outside valid integer bounds or startDate is not YYYY-MM-01.".into(),
            None,
            None,
            None,
            None,
        );
    }
    if start_ymd
        .try_add_months(c.term_months as i32, Some(1))
        .is_none_or(|d| !(0..=9999).contains(&d.year))
    {
        return fail_value(
            "INVALID_INPUT",
            "CONTRACT",
            0,
            "Contract maturity date exceeds supported 4-digit ISO year range (0000..=9999).".into(),
            None,
            None,
            None,
            None,
        );
    }
    if !matches!(
        c.waterfall.as_str(),
        "INTEREST_FEES_PRINCIPAL" | "FEES_INTEREST_PRINCIPAL" | "INTEREST_PRINCIPAL_FEES"
    ) {
        return fail_value(
            "INVALID_INPUT",
            "CONTRACT",
            0,
            format!("Unsupported waterfall order \"{}\".", c.waterfall),
            None,
            None,
            None,
            None,
        );
    }
    if Ymd::parse(&input.as_of).is_none() || input.as_of.as_str() < c.start_date.as_str() {
        return fail_value(
            "INVALID_INPUT",
            "EVENT_DATE",
            0,
            "asOf date must be a valid YYYY-MM-DD on or after contract startDate.".into(),
            None,
            None,
            None,
            None,
        );
    }

    let mut rule_map = HashMap::new();
    for rule in &c.fee_rules {
        if let Some(err) = validate_fee_rule(rule) {
            return fail_value(
                "INVALID_INPUT",
                "CUSTOM_RULE",
                0,
                err,
                None,
                Some(&rule.code),
                None,
                None,
            );
        }
        rule_map.insert(rule.code.clone(), rule.clone());
    }

    let mut seen_ids = HashSet::new();
    let mut prev_date = c.start_date.as_str();
    for (i, ev) in input.events.iter().enumerate() {
        let at = i + 1;
        if ev.sequence() != at {
            return fail_value(
                "INVALID_INPUT",
                "EVENT_ORDER",
                at,
                format!("Event sequence must be strictly contiguous starting at 1 (expected {}).", at),
                None,
                None,
                None,
                None,
            );
        }
        let eid = ev.id();
        if eid.trim().is_empty() || !seen_ids.insert(eid.to_string()) {
            return fail_value(
                "INVALID_INPUT",
                "DUPLICATE_ID",
                at,
                format!("Duplicate or empty event ID \"{}\".", eid),
                None,
                None,
                None,
                None,
            );
        }
        let ed = ev.effective_date();
        if Ymd::parse(ed).is_none() || ed < prev_date || ed > input.as_of.as_str() {
            return fail_value(
                "INVALID_INPUT",
                "EVENT_DATE",
                at,
                format!(
                    "Event {} date {} must be monotonic and <= asOf ({}).",
                    eid, ed, input.as_of
                ),
                Some(eid),
                None,
                None,
                None,
            );
        }
        let p = ev.period();
        if p == 0 || p > c.term_months {
            return fail_value(
                "INVALID_INPUT",
                "CONTRACT",
                at,
                format!(
                    "Event {} period {} must be between 1 and {}.",
                    eid, p, c.term_months
                ),
                Some(eid),
                None,
                None,
                None,
            );
        }
        // #335 item 6: event period must not claim a future billing period that has not yet started on effectiveDate.
        if let (Some(cs), Some(ey)) = (Ymd::parse(&c.start_date), Ymd::parse(ed)) {
            if let Some(p_start) = cs.try_add_months((p - 1) as i32, Some(1)) {
                if ey < p_start {
                    return fail_value(
                        "INVALID_INPUT",
                        "EVENT_DATE",
                        at,
                        format!(
                            "Event {} date {} precedes period {} start date {}.",
                            eid, ed, p, p_start
                        ),
                        Some(eid),
                        None,
                        None,
                        None,
                    );
                }
            }
        }
        prev_date = ed;
        match ev {
            FeeLedgerEvent::InterestAdjust { amount_cents, .. } => {
                if *amount_cents == 0
                    || !amount_cents
                        .checked_abs()
                        .is_some_and(|v| v <= crate::MAX_MONETARY_CENTS)
                {
                    return fail_value(
                        "INVALID_INPUT",
                        "CONTRACT",
                        at,
                        format!(
                            "Interest adjustment {} requires a non-zero signed integer cent amount within ±{}.",
                            eid,
                            crate::MAX_MONETARY_CENTS
                        ),
                        Some(eid),
                        None,
                        None,
                        None,
                    );
                }
            }
            FeeLedgerEvent::FeeRefund {
                amount_cents, mode, ..
            } => {
                if !matches!(
                    mode.as_str(),
                    "CASH_REFUND" | "CREDIT_TO_PRINCIPAL" | "BACKDATED_REVERSAL"
                ) {
                    return fail_value(
                        "INVALID_INPUT",
                        "CONTRACT",
                        at,
                        format!("Unsupported fee_refund mode \"{}\" at event {}.", mode, eid),
                        Some(eid),
                        None,
                        None,
                        None,
                    );
                }
                if !(1..=crate::MAX_MONETARY_CENTS).contains(amount_cents) {
                    return fail_value(
                        "INVALID_INPUT",
                        "CONTRACT",
                        at,
                        format!(
                            "Event {} requires a positive integer cent amount <= {}.",
                            eid,
                            crate::MAX_MONETARY_CENTS
                        ),
                        Some(eid),
                        None,
                        None,
                        None,
                    );
                }
            }
            FeeLedgerEvent::Payment { amount_cents, .. }
            | FeeLedgerEvent::FeeAssess { amount_cents, .. }
            | FeeLedgerEvent::FeeWaive { amount_cents, .. } => {
                if !(1..=crate::MAX_MONETARY_CENTS).contains(amount_cents) {
                    return fail_value(
                        "INVALID_INPUT",
                        "CONTRACT",
                        at,
                        format!(
                            "Event {} requires a positive integer cent amount <= {}.",
                            eid,
                            crate::MAX_MONETARY_CENTS
                        ),
                        Some(eid),
                        None,
                        None,
                        None,
                    );
                }
            }
        }
    }

    let primary = match run_single_pass(input, &rule_map) {
        Ok(p) => p,
        Err(err_val) => return err_val,
    };

    let mut retro = RetroactiveInterestAudit {
        triggered: false,
        reversed_fee_ids: Vec::new(),
        actual_interest_before_adjust_cents: primary.totals.accrued_interest_cents,
        counterfactual_interest_cents: primary.totals.accrued_interest_cents,
        phantom_interest_cents: 0,
        required_interest_adjustment_cents: 0,
        posted_interest_adjustment_cents: primary.totals.interest_adjusted_cents,
        unremediated_interest_delta_cents: 0,
        actual_ending_principal_cents: primary.totals.ending_principal_cents,
        counterfactual_ending_principal_cents: primary.totals.ending_principal_cents,
        ending_balance_drift_cents: 0,
        fully_remediated: true,
    };

    if !primary.reversed_fee_ids.is_empty() {
        let rev_set: HashSet<&str> = primary.reversed_fee_ids.iter().map(|s| s.as_str()).collect();
        // Scale counterfactual strictly to the refunded/waived amount per reversed fee
        let mut reversed_amount_by_fee: HashMap<&str, i64> = HashMap::new();
        for f in &primary.fees {
            if rev_set.contains(f.fee_id.as_str()) {
                let rev_amt = f.refunded_cents.saturating_add(f.waived_cents);
                reversed_amount_by_fee.insert(f.fee_id.as_str(), rev_amt);
            }
        }
        let mut clean_events = Vec::new();
        for ev in &input.events {
            match ev {
                FeeLedgerEvent::FeeAssess {
                    id,
                    sequence,
                    effective_date,
                    period,
                    fee_code,
                    amount_cents,
                    channel,
                    reason,
                } if rev_set.contains(id.as_str()) => {
                    let rev_amt = *reversed_amount_by_fee.get(id.as_str()).unwrap_or(&0);
                    let remaining_amt = (*amount_cents - rev_amt).max(0);
                    if remaining_amt > 0 {
                        let next_seq = clean_events.len() + 1;
                        let _ = sequence;
                        clean_events.push(FeeLedgerEvent::FeeAssess {
                            id: id.clone(),
                            sequence: next_seq,
                            effective_date: effective_date.clone(),
                            period: *period,
                            fee_code: fee_code.clone(),
                            amount_cents: remaining_amt,
                            channel: channel.clone(),
                            reason: reason.clone(),
                        });
                    }
                }
                FeeLedgerEvent::FeeRefund { fee_id, .. } | FeeLedgerEvent::FeeWaive { fee_id, .. }
                    if rev_set.contains(fee_id.as_str()) => {}
                FeeLedgerEvent::InterestAdjust {
                    reason,
                    reference_fee_id,
                    ..
                } if reason == "FEE_REVERSAL_RETRO_INTEREST"
                    || reference_fee_id
                        .as_deref()
                        .map(|r| rev_set.contains(r))
                        .unwrap_or(false) => {}
                _ => {
                    let next_seq = clean_events.len() + 1;
                    clean_events.push(ev.with_sequence(next_seq));
                }
            }
        }
        let clean_input = FeeLedgerInput {
            version: input.version.clone(),
            loan_id: input.loan_id.clone(),
            as_of: input.as_of.clone(),
            contract: input.contract.clone(),
            events: clean_events,
        };
        match run_single_pass(&clean_input, &rule_map) {
            Ok(clean) => {
                let Some(phantom) = primary
                    .totals
                    .accrued_interest_cents
                    .checked_sub(clean.totals.accrued_interest_cents)
                else {
                    return fail_value(
                        "INVALID_INPUT",
                        "CONTRACT",
                        0,
                        "Retroactive phantom interest calculation overflowed i64.".into(),
                        None,
                        None,
                        None,
                        None,
                    );
                };
                let Some(required) = phantom.checked_neg() else {
                    return fail_value(
                        "INVALID_INPUT",
                        "CONTRACT",
                        0,
                        "Retroactive required interest adjustment overflowed i64.".into(),
                        None,
                        None,
                        None,
                        None,
                    );
                };
                let posted = primary.totals.interest_adjusted_cents;
                let Some(unremediated) = posted.checked_sub(required) else {
                    return fail_value(
                        "INVALID_INPUT",
                        "CONTRACT",
                        0,
                        "Retroactive unremediated delta overflowed i64.".into(),
                        None,
                        None,
                        None,
                        None,
                    );
                };
                let primary_total_owed = primary
                    .totals
                    .ending_principal_cents
                    .checked_add(primary.totals.unpaid_interest_cents)
                    .and_then(|v| v.checked_sub(primary.cash_refunded_fees_cents));
                let clean_total_owed = clean
                    .totals
                    .ending_principal_cents
                    .checked_add(clean.totals.unpaid_interest_cents);
                let Some(drift) = primary_total_owed
                    .and_then(|p| clean_total_owed.and_then(|c| p.checked_sub(c)))
                else {
                    return fail_value(
                        "INVALID_INPUT",
                        "CONTRACT",
                        0,
                        "Retroactive ending balance drift overflowed i64.".into(),
                        None,
                        None,
                        None,
                        None,
                    );
                };
                retro = RetroactiveInterestAudit {
                    triggered: true,
                    reversed_fee_ids: primary.reversed_fee_ids.clone(),
                    actual_interest_before_adjust_cents: primary.totals.accrued_interest_cents,
                    counterfactual_interest_cents: clean.totals.accrued_interest_cents,
                    phantom_interest_cents: phantom,
                    required_interest_adjustment_cents: required,
                    posted_interest_adjustment_cents: posted,
                    unremediated_interest_delta_cents: unremediated,
                    actual_ending_principal_cents: primary.totals.ending_principal_cents,
                    counterfactual_ending_principal_cents: clean.totals.ending_principal_cents,
                    ending_balance_drift_cents: drift,
                    fully_remediated: unremediated == 0 && drift == 0,
                };
            }
            Err(clean_err) => {
                let status = clean_err
                    .get("status")
                    .and_then(|v| v.as_str())
                    .unwrap_or("RULE_VIOLATION");
                let code = clean_err
                    .get("code")
                    .and_then(|v| v.as_str())
                    .unwrap_or("NEGATIVE_BALANCE");
                let detail = clean_err
                    .get("message")
                    .and_then(|v| v.as_str())
                    .unwrap_or("counterfactual replay failed");
                return fail_value(
                    status,
                    code,
                    0,
                    format!(
                        "Counterfactual retroactive audit failed after reversing fee(s) {}: {}",
                        primary.reversed_fee_ids.join(", "),
                        detail
                    ),
                    None,
                    None,
                    None,
                    None,
                );
            }
        }
    }

    json!({
        "version": FEE_LEDGER_VERSION,
        "status": "CALCULATED",
        "loanId": input.loan_id,
        "asOf": input.as_of,
        "regularPaymentCents": primary.regular_payment_cents,
        "waterfall": input.contract.waterfall,
        "steps": primary.steps,
        "fees": primary.fees,
        "totals": primary.totals,
        "retroactiveAudit": retro
    })
}

fn fmt_usd(cents: i64) -> String {
    let abs = cents.unsigned_abs();
    let dollars = abs / 100;
    let rem = abs % 100;
    let d_str = dollars.to_string();
    let mut with_commas = String::new();
    for (i, ch) in d_str.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            with_commas.push(',');
        }
        with_commas.push(ch);
    }
    let formatted_dollars: String = with_commas.chars().rev().collect();
    format!("${}.{:02}", formatted_dollars, rem)
}

fn fmt_signed_usd(cents: i64) -> String {
    if cents < 0 {
        format!("-{}", fmt_usd(cents))
    } else if cents > 0 {
        format!("+{}", fmt_usd(cents))
    } else {
        fmt_usd(0)
    }
}

fn fmt_signed_cents(cents: i64) -> String {
    if cents > 0 {
        format!("+{}¢", cents)
    } else {
        format!("{}¢", cents)
    }
}

pub fn compare_fee_ledger(result: &Value, statement: Option<&ServicerFeeStatement>) -> FeeComparisonVerdict {
    let status = result.get("status").and_then(|v| v.as_str()).unwrap_or("");
    if status != "CALCULATED" {
        let code = result.get("code").and_then(|v| v.as_str()).unwrap_or("UNKNOWN");
        let msg = result.get("message").and_then(|v| v.as_str()).unwrap_or("Blocked");
        return FeeComparisonVerdict {
            status: "POLICY_BLOCKED".into(),
            headline: format!("{} · {}", status, code),
            ending_principal_delta_cents: None,
            interest_delta_cents: None,
            net_fees_delta_cents: None,
            unremediated_interest_delta_cents: None,
            findings: vec![msg.into()],
        };
    }

    let Ok(totals) = serde_json::from_value::<FeeTotals>(result["totals"].clone()) else {
        return FeeComparisonVerdict {
            status: "POLICY_BLOCKED".into(),
            headline: "INVALID_INPUT · MALFORMED_RESULT".into(),
            ending_principal_delta_cents: None,
            interest_delta_cents: None,
            net_fees_delta_cents: None,
            unremediated_interest_delta_cents: None,
            findings: vec!["Fee ledger result is missing valid totals.".into()],
        };
    };
    let Ok(audit) = serde_json::from_value::<RetroactiveInterestAudit>(result["retroactiveAudit"].clone()) else {
        return FeeComparisonVerdict {
            status: "POLICY_BLOCKED".into(),
            headline: "INVALID_INPUT · MALFORMED_RESULT".into(),
            ending_principal_delta_cents: None,
            interest_delta_cents: None,
            net_fees_delta_cents: None,
            unremediated_interest_delta_cents: None,
            findings: vec!["Fee ledger result is missing valid retroactiveAudit.".into()],
        };
    };
    let expected_net_fees = match totals
        .assessed_fees_cents
        .checked_sub(totals.waived_fees_cents)
        .and_then(|v| v.checked_sub(totals.refunded_fees_cents))
    {
        Some(v) => v,
        None => {
            return FeeComparisonVerdict {
                status: "POLICY_BLOCKED".into(),
                headline: "INVALID_INPUT · ARITHMETIC_OVERFLOW".into(),
                ending_principal_delta_cents: None,
                interest_delta_cents: None,
                net_fees_delta_cents: None,
                unremediated_interest_delta_cents: None,
                findings: vec!["Expected net fees calculation overflowed signed 64-bit integer bounds.".into()],
            };
        }
    };
    let cash_refunded_fees: i64 = result
        .get("fees")
        .and_then(|v| v.as_array())
        .map(|arr| {
            arr.iter()
                .filter(|f| f.get("refundMode").and_then(|m| m.as_str()) == Some("CASH_REFUND"))
                .filter_map(|f| f.get("refundedCents").and_then(|c| c.as_i64()))
                .fold(0i64, i64::saturating_add)
        })
        .unwrap_or(0);
    let target_principal = if audit.triggered {
        match audit.counterfactual_ending_principal_cents.checked_add(cash_refunded_fees) {
            Some(v) => v,
            None => {
                return FeeComparisonVerdict {
                    status: "POLICY_BLOCKED".into(),
                    headline: "INVALID_INPUT · ARITHMETIC_OVERFLOW".into(),
                    ending_principal_delta_cents: None,
                    interest_delta_cents: None,
                    net_fees_delta_cents: None,
                    unremediated_interest_delta_cents: None,
                    findings: vec!["Target principal calculation overflowed signed 64-bit integer bounds.".into()],
                };
            }
        }
    } else {
        totals.ending_principal_cents
    };
    let target_interest = if audit.triggered {
        audit.counterfactual_interest_cents
    } else {
        totals.net_interest_cents
    };

    let mut findings = Vec::new();
    if audit.triggered && !audit.fully_remediated {
        findings.push(format!(
            "Reversed fee(s) {} caused {} ({}¢) of phantom interest during the charge→refund window.",
            audit.reversed_fee_ids.join(", "),
            fmt_usd(audit.phantom_interest_cents),
            audit.phantom_interest_cents
        ));
        findings.push(format!(
            "Required retroactive interest adjustment: {} ({}¢); posted: {} ({}¢) — unremediated delta: {} ({}).",
            fmt_signed_usd(audit.required_interest_adjustment_cents),
            audit.required_interest_adjustment_cents,
            fmt_signed_usd(audit.posted_interest_adjustment_cents),
            audit.posted_interest_adjustment_cents,
            fmt_signed_usd(audit.unremediated_interest_delta_cents),
            fmt_signed_cents(audit.unremediated_interest_delta_cents)
        ));
        findings.push(format!(
            "Ending principal drift vs. clean counterfactual replay: {} ({}).",
            fmt_signed_usd(audit.ending_balance_drift_cents),
            fmt_signed_cents(audit.ending_balance_drift_cents)
        ));
    } else if audit.triggered {
        findings.push(format!(
            "Fee reversal ({}) fully remediated: {} ({}¢) phantom interest offset by {} ({}¢) retroactive adjustment ($0.00 / 0¢ balance drift).",
            audit.reversed_fee_ids.join(", "),
            fmt_usd(audit.phantom_interest_cents),
            audit.phantom_interest_cents,
            fmt_signed_usd(audit.posted_interest_adjustment_cents),
            audit.posted_interest_adjustment_cents
        ));
    }

    let mut ep_delta = None;
    let mut int_delta = None;
    let mut fee_delta = None;
    let mut adj_delta = None;

    if let Some(st) = statement {
        let (Some(ep), Some(id), Some(fd), Some(iad)) = (
            st.reported_ending_principal_cents.checked_sub(target_principal),
            st.reported_total_interest_cents.checked_sub(target_interest),
            st.reported_net_fees_cents.checked_sub(expected_net_fees),
            st.reported_interest_adjust_cents.checked_sub(totals.interest_adjusted_cents),
        ) else {
            return FeeComparisonVerdict {
                status: "POLICY_BLOCKED".into(),
                headline: "INVALID_INPUT · ARITHMETIC_OVERFLOW".into(),
                ending_principal_delta_cents: None,
                interest_delta_cents: None,
                net_fees_delta_cents: None,
                unremediated_interest_delta_cents: None,
                findings: vec!["Servicer statement delta overflowed signed 64-bit integer bounds.".into()],
            };
        };
        ep_delta = Some(ep);
        int_delta = Some(id);
        fee_delta = Some(fd);
        adj_delta = Some(iad);

        if ep != 0 {
            findings.push(format!(
                "Servicer ({}) reported ending principal {} vs. clean expected {} (delta {} / {}).",
                st.source,
                fmt_usd(st.reported_ending_principal_cents),
                fmt_usd(target_principal),
                fmt_signed_usd(ep),
                fmt_signed_cents(ep)
            ));
        }
        if id != 0 {
            findings.push(format!(
                "Servicer reported net interest {} vs. clean expected {} (delta {} / {}).",
                fmt_usd(st.reported_total_interest_cents),
                fmt_usd(target_interest),
                fmt_signed_usd(id),
                fmt_signed_cents(id)
            ));
        }
        if fd != 0 {
            findings.push(format!(
                "Servicer reported net fees {} vs. expected {} (delta {} / {}).",
                fmt_usd(st.reported_net_fees_cents),
                fmt_usd(expected_net_fees),
                fmt_signed_usd(fd),
                fmt_signed_cents(fd)
            ));
        }
        if iad != 0 {
            findings.push(format!(
                "Servicer reported interest adjustments {} vs. expected {} (delta {} / {}).",
                fmt_usd(st.reported_interest_adjust_cents),
                fmt_usd(totals.interest_adjusted_cents),
                fmt_signed_usd(iad),
                fmt_signed_cents(iad)
            ));
        }
    }

    if audit.triggered && !audit.fully_remediated {
        return FeeComparisonVerdict {
            status: "RETRO_INTEREST_UNREMEDIATED".into(),
            headline: format!(
                "Fee refunded, but {} phantom interest remains unremediated",
                fmt_signed_usd(audit.unremediated_interest_delta_cents)
            ),
            ending_principal_delta_cents: Some(ep_delta.unwrap_or(audit.ending_balance_drift_cents)),
            interest_delta_cents: Some(int_delta.unwrap_or(audit.unremediated_interest_delta_cents)),
            net_fees_delta_cents: Some(fee_delta.unwrap_or(0)),
            unremediated_interest_delta_cents: Some(audit.unremediated_interest_delta_cents),
            findings,
        };
    }

    if statement.is_some()
        && (ep_delta != Some(0) || int_delta != Some(0) || fee_delta != Some(0) || adj_delta != Some(0))
    {
        return FeeComparisonVerdict {
            status: "SERVICER_DISCREPANCY".into(),
            headline: "Servicer statement diverges from deterministic fee & adjustment replay".into(),
            ending_principal_delta_cents: ep_delta,
            interest_delta_cents: int_delta,
            net_fees_delta_cents: fee_delta,
            unremediated_interest_delta_cents: Some(audit.unremediated_interest_delta_cents),
            findings,
        };
    }

    FeeComparisonVerdict {
        status: "CLEAN_MATCH".into(),
        headline: if audit.triggered {
            "Fee reversal and retroactive interest adjustment fully match clean replay".into()
        } else {
            "All fees, waivers, and payment allocations match contract policy".into()
        },
        ending_principal_delta_cents: Some(ep_delta.unwrap_or(0)),
        interest_delta_cents: Some(int_delta.unwrap_or(0)),
        net_fees_delta_cents: Some(fee_delta.unwrap_or(0)),
        unremediated_interest_delta_cents: Some(0),
        findings: if findings.is_empty() {
            vec!["All assessed fees, waivers, refunds, and interest accruals match deterministic rules.".into()]
        } else {
            findings
        },
    }
}
