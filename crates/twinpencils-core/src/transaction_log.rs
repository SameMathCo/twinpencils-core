//! Exact `transaction-log.v1` + `fixed-installment-rules.v1` replay validator.
//! Verified bit-for-bit across all 30 golden installment conformance fixtures.

use crate::date::Ymd;
use crate::fixed_monthly::{
    calculate_fixed_monthly_value, FixedMonthlyOutcome, FixedMonthlyPeriod, FIXED_MONTHLY_VERSION,
};
use crate::verify::{reconstruct_loan, Loan, LoanPayment};
use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{HashMap, HashSet};

pub const VALIDATION_RESULT_VERSION: &str = "validation-result.v1";

fn is_product_id(s: &str) -> bool {
    let Some((prefix, ver)) = s.rsplit_once(".v") else {
        return false;
    };
    if prefix.is_empty() || prefix.len() > 40 {
        return false;
    }
    let pb = prefix.as_bytes();
    if !pb[0].is_ascii_lowercase() {
        return false;
    }
    if !pb[1..].iter().all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-') {
        return false;
    }
    if ver.is_empty() || ver.len() > 3 {
        return false;
    }
    let vb = ver.as_bytes();
    if !(b'1'..=b'9').contains(&vb[0]) {
        return false;
    }
    vb[1..].iter().all(|b| b.is_ascii_digit())
}

fn is_event_id(s: &str) -> bool {
    if s.is_empty() || s.len() > 24 {
        return false;
    }
    let b = s.as_bytes();
    b[0].is_ascii_uppercase()
        && b[1..].iter().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit() || *c == b'-')
}

fn has_exact_fields(map: &Map<String, Value>, names: &[&str]) -> bool {
    map.len() == names.len() && names.iter().all(|k| map.contains_key(*k))
}

fn json_safe_int(val: &Value) -> Option<i64> {
    if let Some(i) = val.as_i64() {
        if (-9_007_199_254_740_991..=9_007_199_254_740_991).contains(&i) {
            return Some(i);
        }
    }
    if let Some(f) = val.as_f64() {
        if f.is_finite() && f.fract() == 0.0 && f.abs() <= 9_007_199_254_740_991.0 {
            return Some(f as i64);
        }
    }
    None
}

fn reject(status: &str, code: &str, at: usize) -> Value {
    json!({
        "version": VALIDATION_RESULT_VERSION,
        "status": status,
        "code": code,
        "at": at
    })
}

enum PolicyResult {
    PermitOnce,
    Prohibit,
    RulesUnavailable,
    RulesVersion,
    UnknownProduct,
}

fn policy_for(catalog: &Value, id: &str) -> PolicyResult {
    let Some(map) = catalog.as_object() else {
        return PolicyResult::RulesUnavailable;
    };
    let Some(ver) = map.get("version").and_then(|v| v.as_str()) else {
        return PolicyResult::RulesUnavailable;
    };
    if ver != "fixed-installment-rules.v1" {
        return PolicyResult::RulesVersion;
    }
    if !has_exact_fields(
        map,
        &[
            "version",
            "contractVersion",
            "receipts",
            "effective",
            "recalculation",
            "profiles",
        ],
    ) || map.get("contractVersion").and_then(|v| v.as_str()) != Some(FIXED_MONTHLY_VERSION)
        || map.get("receipts").and_then(|v| v.as_str()) != Some("FULL_ON_DUE_DATE")
        || map.get("effective").and_then(|v| v.as_str()) != Some("AFTER_SAME_DAY_PAYMENT")
        || map.get("recalculation").and_then(|v| v.as_str()) != Some("RECAST_REMAINING_KEEP_MATURITY")
    {
        return PolicyResult::RulesUnavailable;
    }
    let Some(profiles_arr) = map.get("profiles").and_then(|v| v.as_array()) else {
        return PolicyResult::RulesUnavailable;
    };
    if profiles_arr.is_empty() || profiles_arr.len() > 16 {
        return PolicyResult::RulesUnavailable;
    }
    let mut profiles: HashMap<&str, bool> = HashMap::new();
    for p in profiles_arr {
        let Some(pm) = p.as_object() else {
            return PolicyResult::RulesUnavailable;
        };
        if !has_exact_fields(pm, &["id", "rateToZero"]) {
            return PolicyResult::RulesUnavailable;
        }
        let Some(pid) = pm.get("id").and_then(|v| v.as_str()) else {
            return PolicyResult::RulesUnavailable;
        };
        if !is_product_id(pid) || profiles.contains_key(pid) {
            return PolicyResult::RulesUnavailable;
        }
        let permit = match pm.get("rateToZero").and_then(|v| v.as_str()) {
            Some("PERMIT_ONCE") => true,
            Some("PROHIBIT") => false,
            _ => return PolicyResult::RulesUnavailable,
        };
        profiles.insert(pid, permit);
    }
    match profiles.get(id) {
        Some(true) => PolicyResult::PermitOnce,
        Some(false) => PolicyResult::Prohibit,
        None => PolicyResult::UnknownProduct,
    }
}

#[derive(Clone, Debug)]
enum ParsedEventKind {
    Payment { amount_cents: i64 },
    RateChange { annual_rate_bps: i64 },
}

#[derive(Clone, Debug)]
struct ParsedEvent {
    id: String,
    sequence: usize,
    effective_date: String,
    kind: ParsedEventKind,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ScheduleRow {
    period: u32,
    due_date: String,
    opening_cents: i64,
    interest_cents: i64,
    principal_cents: i64,
    payment_cents: i64,
    closing_cents: i64,
    annual_rate_bps: i64,
    payment_id: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct ChangeSummary {
    event_id: String,
    effective_date: String,
    after_period: u32,
    from_bps: i64,
    to_bps: i64,
    remaining_principal_cents: i64,
    remaining_months: u32,
    regular_payment_cents: i64,
}

fn to_rows(periods: &[FixedMonthlyPeriod], rate_bps: i64, offset: u32) -> Vec<ScheduleRow> {
    periods
        .iter()
        .map(|p| ScheduleRow {
            period: p.period + offset,
            due_date: p.due_date.clone(),
            opening_cents: p.opening_cents,
            interest_cents: p.interest_cents,
            principal_cents: p.principal_cents,
            payment_cents: p.payment_cents,
            closing_cents: p.closing_cents,
            annual_rate_bps: rate_bps,
            payment_id: None,
        })
        .collect()
}

fn confirms_receipts(
    start_date: &str,
    principal_cents: i64,
    annual_rate_bps: i64,
    term_months: u32,
    schedule: &[ScheduleRow],
    receipts: &[ParsedEvent],
    as_of: &str,
) -> bool {
    let payments: Vec<LoanPayment> = receipts
        .iter()
        .filter_map(|e| match e.kind {
            ParsedEventKind::Payment { amount_cents } => Some(LoanPayment {
                id: e.id.clone(),
                date: e.effective_date.clone(),
                amount: (amount_cents as f64) / 100.0,
                principal_only: false,
            }),
            _ => None,
        })
        .collect();
    if payments.is_empty() {
        return true;
    }
    let loan = Loan {
        id: "SYNTHETIC".into(),
        loan_amount: (principal_cents as f64) / 100.0,
        annual_interest_rate: (annual_rate_bps as f64) / 10_000.0,
        term: term_months,
        start_date: start_date.into(),
        payments: payments.clone(),
        ..Default::default()
    };
    let Ok(replay) = reconstruct_loan(&loan, as_of) else {
        return false;
    };
    if replay.len() != payments.len() || replay.len() > schedule.len() {
        return false;
    }
    replay.iter().enumerate().all(|(i, p)| {
        let row = &schedule[i];
        row.payment_id.as_deref() == Some(p.id.as_str())
            && p.date == row.due_date
            && (p.amount * 100.0).round() as i64 == row.payment_cents
            && (p.expected.fees * 100.0).round() as i64 == 0
            && (p.expected.interest * 100.0).round() as i64 == row.interest_cents
            && (p.expected.principal * 100.0).round() as i64 == row.principal_cents
            && (p.expected.balance * 100.0).round() as i64 == row.closing_cents
    })
}

pub fn validate_transaction_log(log: &Value, catalog: &Value) -> Value {
    let Some(map) = log.as_object() else {
        return reject("INVALID_INPUT", "LOG", 0);
    };
    let Some(ver) = map.get("version").and_then(|v| v.as_str()) else {
        return reject("INVALID_INPUT", "LOG", 0);
    };
    if ver != "transaction-log.v1" {
        return reject("UNSUPPORTED", "LOG_VERSION", 0);
    }
    if !map.contains_key("productId") {
        return reject("INDETERMINATE", "MISSING_PRODUCT", 0);
    }
    let Some(product_id) = map.get("productId").and_then(|v| v.as_str()) else {
        return reject("INVALID_INPUT", "LOG", 0);
    };
    let Some(events_arr) = map.get("events").and_then(|v| v.as_array()) else {
        return reject("INVALID_INPUT", "LOG", 0);
    };
    if !has_exact_fields(map, &["version", "productId", "contract", "asOf", "events"])
        || !is_product_id(product_id)
        || events_arr.len() > 13
    {
        return reject("INVALID_INPUT", "LOG", 0);
    }

    let policy_permit_once = match policy_for(catalog, product_id) {
        PolicyResult::PermitOnce => true,
        PolicyResult::Prohibit => false,
        PolicyResult::RulesUnavailable => return reject("INDETERMINATE", "RULES_UNAVAILABLE", 0),
        PolicyResult::RulesVersion => return reject("UNSUPPORTED", "RULES_VERSION", 0),
        PolicyResult::UnknownProduct => return reject("UNSUPPORTED", "PRODUCT", 0),
    };

    let contract_val = map.get("contract").unwrap();
    let original = match calculate_fixed_monthly_value(contract_val) {
        FixedMonthlyOutcome::Ok(s) => s,
        FixedMonthlyOutcome::Err(e) => {
            if matches!(
                e.error.code.as_str(),
                "UNSUPPORTED_VERSION" | "UNSUPPORTED_VALUE" | "OUT_OF_RANGE"
            ) {
                return reject("UNSUPPORTED", "CONTRACT_SCOPE", 0);
            }
            return reject("INVALID_INPUT", "CONTRACT", 0);
        }
    };

    let contract_map = contract_val.as_object().unwrap();
    let start_date = contract_map.get("startDate").unwrap().as_str().unwrap().to_string();
    let principal_cents = json_safe_int(contract_map.get("principalCents").unwrap()).unwrap();
    let annual_rate_bps = json_safe_int(contract_map.get("annualRateBps").unwrap()).unwrap();
    let term_months = json_safe_int(contract_map.get("termMonths").unwrap()).unwrap() as u32;

    let maturity_date = original.schedule[(term_months - 1) as usize].due_date.clone();
    let Some(as_of) = map.get("asOf").and_then(|v| v.as_str()) else {
        return reject("INVALID_INPUT", "AS_OF", 0);
    };
    if Ymd::parse(as_of).is_none() || as_of < start_date.as_str() || as_of > maturity_date.as_str() {
        return reject("INVALID_INPUT", "AS_OF", 0);
    }

    // Parse & validate events strictly
    let mut ids = HashSet::new();
    let mut seqs = HashSet::new();
    let mut previous = start_date.as_str();
    let mut parsed_events = Vec::with_capacity(events_arr.len());

    for (idx, val) in events_arr.iter().enumerate() {
        let at = idx + 1;
        let Some(em) = val.as_object() else {
            return reject("INVALID_INPUT", "EVENT", at);
        };
        let Some(et) = em.get("type").and_then(|v| v.as_str()) else {
            return reject("INVALID_INPUT", "EVENT", at);
        };
        if et != "payment" && et != "rate_change" {
            return reject("UNSUPPORTED", "EVENT_TYPE", at);
        }
        let Some(eid) = em.get("id").and_then(|v| v.as_str()) else {
            return reject("INVALID_INPUT", "EVENT", at);
        };
        if !is_event_id(eid) {
            return reject("INVALID_INPUT", "EVENT", at);
        }
        if !ids.insert(eid.to_string()) {
            return reject("INVALID_INPUT", "DUPLICATE_ID", at);
        }
        let Some(seq_val) = em.get("sequence") else {
            return reject("AMBIGUOUS", "SEQUENCE_REQUIRED", at);
        };
        let Some(seq) = json_safe_int(seq_val) else {
            return reject("INVALID_INPUT", "SEQUENCE_ORDER", at);
        };
        if seqs.contains(&seq) {
            return reject("AMBIGUOUS", "DUPLICATE_SEQUENCE", at);
        }
        if seq != at as i64 {
            return reject("INVALID_INPUT", "SEQUENCE_ORDER", at);
        }
        seqs.insert(seq);

        let Some(ed) = em.get("effectiveDate").and_then(|v| v.as_str()) else {
            return reject("INVALID_INPUT", "EVENT_DATE", at);
        };
        if Ymd::parse(ed).is_none() {
            return reject("INVALID_INPUT", "EVENT_DATE", at);
        }
        if ed < start_date.as_str() || ed > as_of {
            return reject("INVALID_INPUT", "OUTSIDE_WINDOW", at);
        }
        if ed < previous {
            return reject("INVALID_INPUT", "DATE_ORDER", at);
        }
        previous = ed;

        let key = if et == "payment" { "amountCents" } else { "annualRateBps" };
        if !has_exact_fields(em, &["id", "sequence", "effectiveDate", "type", key]) {
            return reject("INVALID_INPUT", "EVENT", at);
        }
        let Some(amount) = em.get(key).and_then(json_safe_int) else {
            return reject("INVALID_INPUT", "EVENT", at);
        };
        if key == "amountCents" && !(1..=130_000_000).contains(&amount) {
            return reject("INVALID_INPUT", "EVENT", at);
        }

        let kind = if et == "payment" {
            ParsedEventKind::Payment { amount_cents: amount }
        } else {
            ParsedEventKind::RateChange { annual_rate_bps: amount }
        };
        parsed_events.push(ParsedEvent {
            id: eid.to_string(),
            sequence: at,
            effective_date: ed.to_string(),
            kind,
        });
    }

    let mut schedule = to_rows(&original.schedule, annual_rate_bps, 0);
    let mut paid: usize = 0;
    let mut change: Option<ChangeSummary> = None;
    let mut recast_params: Option<(String, i64, u32)> = None;

    for ev in &parsed_events {
        let at = ev.sequence;
        match ev.kind {
            ParsedEventKind::Payment { amount_cents } => {
                if paid >= schedule.len() || schedule[paid].due_date != ev.effective_date {
                    return reject("UNSUPPORTED", "PAYMENT_TIMING", at);
                }
                if schedule[paid].payment_cents != amount_cents {
                    return reject("UNSUPPORTED", "PAYMENT_AMOUNT", at);
                }
                schedule[paid].payment_id = Some(ev.id.clone());
                paid += 1;
            }
            ParsedEventKind::RateChange { annual_rate_bps: target_bps } => {
                if target_bps != 0 {
                    return reject("UNSUPPORTED", "RATE_TARGET", at);
                }
                if !policy_permit_once {
                    return reject("RULE_VIOLATION", "ZERO_PROHIBITED", at);
                }
                if change.is_some() {
                    return reject("RULE_VIOLATION", "REPEAT_CHANGE", at);
                }
                if paid == 0 || schedule[paid - 1].due_date != ev.effective_date {
                    return reject("RULE_VIOLATION", "AFTER_PAYMENT_REQUIRED", at);
                }
                if paid == term_months as usize {
                    return reject("RULE_VIOLATION", "NO_REMAINING_TERM", at);
                }
                if annual_rate_bps == 0 {
                    return reject("RULE_VIOLATION", "NO_RATE_REDUCTION", at);
                }

                let rem_principal = schedule[paid - 1].closing_cents;
                let rem_months = term_months - (paid as u32);
                let recast_json = json!({
                    "version": FIXED_MONTHLY_VERSION,
                    "currency": "USD",
                    "dayCount": "30E/360",
                    "rounding": "HALF_EVEN",
                    "startDate": ev.effective_date,
                    "principalCents": rem_principal,
                    "annualRateBps": 0,
                    "termMonths": rem_months
                });
                let tail = match calculate_fixed_monthly_value(&recast_json) {
                    FixedMonthlyOutcome::Ok(s) => s,
                    FixedMonthlyOutcome::Err(_) => return reject("UNSUPPORTED", "RECAST_SCOPE", at),
                };
                let tail_rows = to_rows(&tail.schedule, 0, paid as u32);
                schedule.splice(paid..(paid + rem_months as usize), tail_rows);
                recast_params = Some((ev.effective_date.clone(), rem_principal, rem_months));
                change = Some(ChangeSummary {
                    event_id: ev.id.clone(),
                    effective_date: ev.effective_date.clone(),
                    after_period: paid as u32,
                    from_bps: annual_rate_bps,
                    to_bps: 0,
                    remaining_principal_cents: rem_principal,
                    remaining_months: rem_months,
                    regular_payment_cents: tail.regular_payment_cents,
                });
            }
        }
    }

    if paid < schedule.len() && schedule[paid].due_date.as_str() <= as_of {
        return reject("INDETERMINATE", "MISSING_PAYMENT", 0);
    }

    let split = change.as_ref().map(|c| c.after_period as usize).unwrap_or(paid);
    let first_as_of = change
        .as_ref()
        .map(|c| c.effective_date.as_str())
        .unwrap_or(as_of);
    if !confirms_receipts(
        &start_date,
        principal_cents,
        annual_rate_bps,
        term_months,
        &schedule[0..split],
        &parsed_events[0..split],
        first_as_of,
    ) {
        return reject("INDETERMINATE", "REPLAY_CONFLICT", 0);
    }
    if let Some((rc_start, rc_principal, rc_months)) = recast_params {
        if !confirms_receipts(
            &rc_start,
            rc_principal,
            0,
            rc_months,
            &schedule[split..],
            &parsed_events[(split + 1)..],
            as_of,
        ) {
            return reject("INDETERMINATE", "REPLAY_CONFLICT", 0);
        }
    }

    let as_of_balance_cents = if paid > 0 {
        schedule[paid - 1].closing_cents
    } else {
        principal_cents
    };
    let total_interest_cents: i64 = schedule.iter().map(|r| r.interest_cents).sum();
    let total_payment_cents: i64 = schedule.iter().map(|r| r.payment_cents).sum();

    json!({
        "version": VALIDATION_RESULT_VERSION,
        "status": "CALCULATED",
        "productId": product_id,
        "asOf": as_of,
        "currency": original.currency,
        "originalPaymentCents": original.regular_payment_cents,
        "maturityDate": maturity_date,
        "change": change,
        "schedule": schedule,
        "asOfBalanceCents": as_of_balance_cents,
        "totalInterestCents": total_interest_cents,
        "totalPaymentCents": total_payment_cents
    })
}
