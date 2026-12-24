//! Regression suite for Issue #159:
//! 1. Early-paid-down MONTHLY_ON_BALANCE loan still owed past maturity certifies on late payments.
//! 2. `originationFeeRebateMethod: "RULE_OF_78"` (and legacy `"RULE_OF78"`) accepted; serializes as `"RULE_OF_78"`.
//! 3. `refunds[].mode: "REVERSAL"` accepted as alias of `"BACKDATED_REVERSAL"`.
//! 4. Open loan with origination fee rebate (`PRO_RATA_TIME` / `RULE_OF_78`) certifies across all 3 models.

use serde_json::{json, Value};
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::servicing::{evaluate_servicing_loan, OriginationFeeRebateMethod, ServicingLoanInput};

const MODELS: [&str; 3] = ["DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE", "AMORTIZED"];

fn input(x: Value) -> ServicingLoanInput {
    serde_json::from_value(x).unwrap_or_else(|e| panic!("{e}"))
}

fn summary(x: &Value) -> Value {
    serde_json::to_value(evaluate_servicing_loan(&input(x.clone())).unwrap()).unwrap()["summary"].clone()
}

fn failed(x: &Value) -> Vec<String> {
    let c = certify_servicing_loan(&input(x.clone())).unwrap();
    c.invariants
        .into_iter()
        .filter(|i| !i.passed)
        .map(|i| format!("{}: {}", i.id, i.detail))
        .collect()
}

fn paid_down(day: u8) -> Value {
    let mut deposits: Vec<Value> = (2..=7)
        .map(|m| json!({"id": format!("p{m}"), "effectiveDate": format!("2023-{m:02}-{day}"), "amountCents": 66_429}))
        .collect();
    deposits.push(json!({"id": "large", "effectiveDate": format!("2023-08-{day}"), "amountCents": 1_000_000, "excessTo": "PRINCIPAL"}));
    json!({
        "id": "L1",
        "name": "L1",
        "billingModel": "MONTHLY_ON_BALANCE",
        "startDate": "2023-01-15",
        "snapshotDate": "2026-06-15",
        "principalCents": 2_000_000,
        "annualRateBps": 1200,
        "annualRatePct": 12.0,
        "termMonths": 36,
        "allocationStrategy": "FIFO",
        "convention": "THIRTY_360",
        "roundingMode": "ROUND_HALF_UP",
        "deposits": deposits,
    })
}

fn loan(model: &str, more: Value) -> Value {
    let mut x = json!({
        "id": "L",
        "name": "L",
        "billingModel": model,
        "startDate": "2026-01-01",
        "snapshotDate": "2026-07-01",
        "principalCents": 1_000_000,
        "annualRateBps": 1200,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "allocationStrategy": "FIFO",
        "convention": "THIRTY_360",
        "roundingMode": "ROUND_HALF_UP",
        "deposits": (2..=7).map(|m| json!({"id": format!("p{m}"), "effectiveDate": format!("2026-{m:02}-01"), "amountCents": 88_849})).collect::<Vec<_>>(),
    });
    x.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    x
}

#[test]
fn issue_159_early_paydown_post_maturity_certified() {
    for day in [15, 16, 25] {
        let x = paid_down(day);
        let s = summary(&x);
        assert_eq!(s["remainingPrincipalCents"], json!(731_513), "paid on {day}th");
        assert_eq!(s["totalPaidInterestCents"], json!(130_087), "paid on {day}th");
        assert_eq!(s["accruedInterestToSnapshotCents"], json!(29 * 7_315 + 36_576), "paid on {day}th");
        assert_eq!(failed(&x), Vec::<String>::new(), "paid on {day}th");
    }

    // Tamper killer: post-maturity accrual wipeout (#141) must STILL fail closed!
    let x = paid_down(15);
    let inp = input(x);
    let mut tampered = evaluate_servicing_loan(&inp).unwrap();
    tampered.summary.accrued_interest_to_snapshot_cents = 29 * 7_315;
    tampered.summary.payoff_quote_cents -= 36_576;
    assert_eq!(verify_servicing_report_invariants(&inp, &tampered).unwrap().status, "INVARIANT_FAILED");
}

#[test]
fn issue_159_fee_rebate_accepts_and_serializes_rule_of_78() {
    assert_eq!(
        serde_json::to_string(&OriginationFeeRebateMethod::RuleOf78).unwrap(),
        "\"RULE_OF_78\""
    );
    for model in MODELS {
        for name in ["RULE_OF_78", "RULE_OF78"] {
            let s = summary(&loan(model, json!({"originationFeeCents": 50_000, "originationFeeRebateMethod": name})));
            assert_eq!(s["originationFeeRebateCents"], json!(13_462), "{model} {name}");
        }
    }
}

#[test]
fn issue_159_refund_accepts_reversal_alias() {
    for model in MODELS {
        let owed = |mode: &str| {
            let refund = json!({"id": "r", "effectiveDate": "2026-03-15", "amountCents": 88_849, "mode": mode});
            let deposits = json!([{"id": "p", "effectiveDate": "2026-02-01", "amountCents": 177_698, "refunds": [refund]}]);
            summary(&loan(model, json!({"snapshotDate": "2026-05-01", "deposits": deposits})))["payoffQuoteCents"].clone()
        };
        assert_eq!(owed("REVERSAL"), owed("BACKDATED_REVERSAL"), "{model}");
    }
}

#[test]
fn issue_159_open_payoff_quote_with_origination_fee_rebate_certified() {
    for model in MODELS {
        for (method, exp_reb) in [("PRO_RATA_TIME", 25_205), ("RULE_OF_78", 13_462)] {
            let x = loan(model, json!({"originationFeeCents": 50_000, "originationFeeRebateMethod": method}));
            assert_eq!(summary(&x)["originationFeeRebateCents"], json!(exp_reb), "{model} {method}");
            assert_eq!(summary(&x)["payoffQuoteCents"], json!(514_920 - exp_reb), "{model} {method}");
            assert_eq!(failed(&x), Vec::<String>::new(), "{model} {method}");
        }
    }
}
