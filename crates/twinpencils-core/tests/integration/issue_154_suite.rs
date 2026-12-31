//! Regression and hardening suite for Issue #154:
//! Late-fee bill-gap credit transparency (`bills[].lateFeeCreditCents`, `summary.lateFeeCreditCents`,
//! `LATE_FEE_COUNTED_ON_BILL` warning) and `amountsAsked` statement audit.

use serde_json::{json, Value};
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::servicing::{
    evaluate_servicing_loan, evaluate_servicing_portfolio_with_options, ServicingLoanInput,
    ServicingPortfolioOptions, ServicingReportSection,
};

const MODELS: [&str; 3] = ["DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE", "AMORTIZED"];
const DAYS: [&str; 5] = ["2026-02-19", "2026-03-19", "2026-04-19", "2026-05-19", "2026-06-14"];
const FEE_DAYS: [&str; 4] = ["2026-02-16", "2026-03-16", "2026-04-16", "2026-05-16"];

fn loan(model: &str, amounts: &[i64], more: Value) -> ServicingLoanInput {
    let mut x = json!({
        "id": "late fees", "name": "late fees", "startDate": "2026-01-05", "snapshotDate": "2026-06-17",
        "principalCents": 2_000_000, "annualRateBps": 1150, "annualRatePct": 11.5, "termMonths": 36,
        "billingModel": model, "convention": "ACTUAL_365", "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "fees": FEE_DAYS.iter().enumerate().map(|(i, d)| json!({
            "id": format!("F{}", i + 1), "effectiveDate": d, "amountCents": 1_500, "kind": "LATE"
        })).collect::<Vec<_>>(),
        "deposits": amounts.iter().enumerate().map(|(i, c)| json!({
            "id": format!("P{}", i + 1), "effectiveDate": DAYS[i], "amountCents": c
        })).collect::<Vec<_>>(),
    });
    x.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    serde_json::from_value(x).unwrap_or_else(|e| panic!("{model}: {e}"))
}

fn run(model: &str, amounts: &[i64], more: Value) -> Value {
    serde_json::to_value(evaluate_servicing_loan(&loan(model, amounts, more)).unwrap()).unwrap()
}

fn bill_of(model: &str) -> i64 {
    cents(&run(model, &[], json!({"fees": [], "snapshotDate": "2026-01-05"}))["bills"][0]["totalDueCents"])
}

fn cents(v: &Value) -> i64 {
    v.as_i64().unwrap_or(0)
}

fn total(r: &Value, field: &str) -> i64 {
    r["bills"].as_array().unwrap().iter().map(|b| cents(&b[field])).sum()
}

fn asked_for(bill: i64) -> Vec<i64> {
    let mut asked: Vec<i64> = Vec::new();
    for i in 0..DAYS.len() as i64 {
        asked.push((i + 1) * bill - asked.iter().sum::<i64>() + if i < 4 { 1_500 } else { 0 });
    }
    asked
}

fn should_be(bill: i64) -> Vec<i64> {
    [1_500, 1_500, 1_500, 1_500, 0].iter().map(|fee| bill + fee).collect()
}

#[test]
fn bills_paid_plus_late_fees_paid_reconciles_with_late_fee_credit() {
    for model in MODELS {
        let r = run(model, &asked_for(bill_of(model)), json!({}));
        let s = &r["summary"];
        let shown = total(&r, "totalPaidCents")
            + cents(&s["totalPaidFeesCents"])
            + cents(&s["unallocatedOverpaymentCents"]);
        assert_eq!(
            shown - cents(&s["lateFeeCreditCents"]),
            cents(&s["totalPaidCents"]),
            "{model}: shown as paid minus lateFeeCreditCents == totalPaidCents"
        );
        assert!(r.get("amountsAsked").is_none(), "{model}: empty amountsAsked omitted from JSON");
    }
}

#[test]
fn bill_closed_with_late_fee_money_reports_credit_and_warning() {
    for model in MODELS {
        let r = run(model, &asked_for(bill_of(model)), json!({}));
        let on_bills: Vec<i64> = r["bills"]
            .as_array()
            .unwrap()
            .iter()
            .take(5)
            .map(|b| cents(&b["lateFeeCreditCents"]))
            .collect();
        assert_eq!(on_bills, [0, 1_500, 1_500, 1_500, 0], "{model}");
        assert_eq!(cents(&r["summary"]["lateFeeCreditCents"]), 4_500, "{model}");
        let found: Vec<(&str, &str)> = r["warnings"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|w| w["code"] == "LATE_FEE_COUNTED_ON_BILL")
            .map(|w| (w["id"].as_str().unwrap(), w["date"].as_str().unwrap()))
            .collect();
        assert_eq!(
            found,
            [("P2", "2026-03-19"), ("P3", "2026-04-19"), ("P4", "2026-05-19")],
            "{model}"
        );
    }
}

#[test]
fn amounts_asked_checked_one_by_one_and_cause_named() {
    for model in MODELS {
        let bill = bill_of(model);
        let (asked, right) = (asked_for(bill), should_be(bill));
        let rows: Vec<Value> = DAYS
            .iter()
            .zip(&asked)
            .map(|(d, c)| json!({"date": d, "amountCents": c}))
            .collect();
        let r = run(model, &asked, json!({"amountsAsked": rows}));
        let checked = r["amountsAsked"].as_array().unwrap();
        for i in 0..5 {
            let (c, short) = (&checked[i], i > 0);
            assert_eq!(
                (cents(&c["askedCents"]), cents(&c["expectedCents"]), cents(&c["differenceCents"])),
                (asked[i], right[i], asked[i] - right[i]),
                "{model}, {}",
                DAYS[i]
            );
            assert_eq!(c["status"], if short { "TOO_LOW" } else { "MATCHES" }, "{model}, {}", DAYS[i]);
            assert_eq!(
                c["cause"],
                if short { json!("LATE_FEE_COUNTED_ON_BILL") } else { Value::Null },
                "{model}, {}",
                DAYS[i]
            );
        }
    }
}

#[test]
fn amounts_asked_supports_statement_sent_before_due_date() {
    for model in MODELS {
        let bill = bill_of(model);
        let statement = |amount: i64| {
            let more = json!({"amountsAsked": [{"date": "2026-02-25", "dueDate": "2026-03-05", "amountCents": amount}]});
            run(model, &asked_for(bill), more)["amountsAsked"][0].clone()
        };
        let full = statement(bill);
        assert_eq!((full["status"].as_str(), cents(&full["expectedCents"])), (Some("MATCHES"), bill), "{model}");
        assert_eq!(full["dueDate"].as_str(), Some("2026-03-05"), "{model}");
        let short = statement(bill - 1_500);
        assert_eq!(
            (short["status"].as_str(), cents(&short["differenceCents"]), short["cause"].as_str()),
            (Some("TOO_LOW"), -1_500, Some("LATE_FEE_COUNTED_ON_BILL")),
            "{model}"
        );
    }
}

#[test]
fn keep_payment_as_large_as_bill_closes_it_under_ftc_444_4() {
    for model in MODELS {
        let r = run(model, &asked_for(bill_of(model)), json!({}));
        let status: Vec<&str> = r["bills"]
            .as_array()
            .unwrap()
            .iter()
            .take(5)
            .map(|b| b["status"].as_str().unwrap())
            .collect();
        assert_eq!(status, ["PAID", "PAID", "PAID", "PAID", "PARTIAL"], "{model}");
        let s = &r["summary"];
        assert_eq!(
            (cents(&s["totalPastDueCents"]), cents(&r["highlights"]["daysPastDue"]), cents(&s["unpaidFeesCents"])),
            (1_500, 12, 0),
            "{model}"
        );
    }
}

#[test]
fn keep_right_amounts_clean_and_no_warning() {
    for model in MODELS {
        let r = run(model, &should_be(bill_of(model)), json!({}));
        let s = &r["summary"];
        assert_eq!(
            (cents(&s["totalPastDueCents"]), cents(&s["unpaidFeesCents"]), r["warnings"].as_array().unwrap().len()),
            (0, 0, 0),
            "{model}"
        );
        assert_eq!(total(&r, "totalPaidCents") + cents(&s["totalPaidFeesCents"]), cents(&s["totalPaidCents"]), "{model}");
        assert_eq!(cents(&s["lateFeeCreditCents"]), 0, "{model}");
    }
}

#[test]
fn keep_fees_count_toward_delinquency_shows_all_60_past_due_and_no_double_count_cause() {
    for model in MODELS {
        let bill = bill_of(model);
        let asked = asked_for(bill);
        let r = run(
            model,
            &asked,
            json!({
                "feesCountTowardDelinquency": true,
                "amountsAsked": [{"date": "2026-03-19", "amountCents": asked[1]}],
            }),
        );
        assert_eq!(cents(&r["summary"]["totalPastDueCents"]), 6_000, "{model}");
        assert_eq!(cents(&r["summary"]["lateFeeCreditCents"]), 0, "{model}");
        let row = &r["amountsAsked"][0];
        assert_eq!(row["status"], "TOO_LOW", "{model}");
        assert!(row.get("cause").is_none(), "{model}: no LATE_FEE_COUNTED_ON_BILL when feesCountTowardDelinquency=true");
    }
}

#[test]
fn keep_certificate_passes_on_both_asked_and_right_amounts() {
    for model in MODELS {
        for amounts in [asked_for, should_be] {
            let c = certify_servicing_loan(&loan(model, &amounts(bill_of(model)), json!({}))).unwrap();
            assert_eq!(c.status, "CERTIFIED", "{model}: {:?}", c.invariants);
            assert_eq!(c.invariants.len(), 7);
        }
    }
}

#[test]
fn paid_off_loan_preserves_late_fee_credit_accounting_and_suppresses_warning() {
    let model = "DAILY_SIMPLE_INTEREST";
    let bill = bill_of(model);
    let asked = asked_for(bill);
    let q = cents(&run(model, &asked, json!({"snapshotDate": "2026-06-20"}))["summary"]["payoffQuoteCents"]);
    let mut x = loan(model, &asked, json!({"snapshotDate": "2026-07-01"}));
    x.deposits.push(serde_json::from_value(json!({
        "id": "PAYOFF", "effectiveDate": "2026-06-20", "amountCents": q
    })).unwrap());
    x.amounts_asked.push(serde_json::from_value(json!({
        "id": "POST_PAYOFF", "date": "2026-06-25", "amountCents": 100
    })).unwrap());
    let r = serde_json::to_value(evaluate_servicing_loan(&x).unwrap()).unwrap();
    let s = &r["summary"];
    assert_eq!(r["highlights"]["isPaidInFull"], true);
    assert_eq!(cents(&s["lateFeeCreditCents"]), 4_500);
    assert_eq!(total(&r, "lateFeeCreditCents"), 4_500);
    let shown = total(&r, "totalPaidCents")
        + cents(&s["totalPaidFeesCents"])
        + cents(&s["unallocatedOverpaymentCents"]);
    assert_eq!(shown - cents(&s["lateFeeCreditCents"]), cents(&s["totalPaidCents"]));
    assert!(
        !r["warnings"].as_array().unwrap().iter().any(|w| w["code"] == "LATE_FEE_COUNTED_ON_BILL"),
        "warning suppressed once loan is paid off"
    );
    let post = &r["amountsAsked"][0];
    assert_eq!(cents(&post["expectedCents"]), 0);
    assert_eq!(post["status"], "TOO_HIGH");
    assert_eq!(certify_servicing_loan(&x).unwrap().status, "CERTIFIED");
}

#[test]
fn amounts_asked_include_filter_validation_auto_late_fees_and_portfolio() {
    let model = "DAILY_SIMPLE_INTEREST";
    let bill = bill_of(model);
    let asked = asked_for(bill);

    // 1. include: ['SUMMARY'] omits amountsAsked
    let r_sum = run(
        model,
        &asked,
        json!({
            "include": ["SUMMARY"],
            "amountsAsked": [{"date": "2026-03-19", "amountCents": asked[1]}],
        }),
    );
    assert!(r_sum.get("amountsAsked").is_none());

    // 2. include: ['AMOUNTS_ASKED'] returns amountsAsked only
    let r_aa = run(
        model,
        &asked,
        json!({
            "include": ["AMOUNTS_ASKED"],
            "amountsAsked": [{"date": "2026-03-19", "amountCents": asked[1]}],
        }),
    );
    assert_eq!(r_aa["amountsAsked"].as_array().unwrap().len(), 1);
    assert!(r_aa.get("bills").is_none());

    // 3. Fail-closed validation (runs even when include omits AMOUNTS_ASKED)
    for bad in [
        json!({"date": "2026-01-04", "amountCents": 100}), // precedes startDate
        json!({"date": "2026-03-19", "dueDate": "2026-03-18", "amountCents": 100}), // dueDate < date
        json!({"date": "2026-03-19", "amountCents": -1}), // negative
        json!({"date": "2026-13-40", "amountCents": 100}), // invalid date
    ] {
        let x = loan(model, &asked, json!({"include": ["SUMMARY"], "amountsAsked": [bad]}));
        assert!(evaluate_servicing_loan(&x).is_err(), "expected validation error for {bad}");
    }

    // 4. applyToLoan: true lateFeeRule auto-assesses late fees inside amountsAsked check
    let mut x_rule = loan(
        model,
        &asked,
        json!({
            "fees": [],
            "lateFeeRule": {
                "graceDays": 10,
                "calculation": {"mode": "FLAT_CENTS", "flatCents": 1_500},
                "applyToLoan": true
            },
            "amountsAsked": [{"date": "2026-03-19", "amountCents": asked[1]}],
        }),
    );
    let r_rule = serde_json::to_value(evaluate_servicing_loan(&x_rule).unwrap()).unwrap();
    assert_eq!(cents(&r_rule["amountsAsked"][0]["expectedCents"]), bill + 1_500);
    assert_eq!(r_rule["amountsAsked"][0]["cause"], "LATE_FEE_COUNTED_ON_BILL");

    // 5. Portfolio call returns amountsAsked cleanly
    x_rule.include = None;
    let port = evaluate_servicing_portfolio_with_options(
        &[x_rule],
        Some(&ServicingPortfolioOptions {
            include: Some(vec![ServicingReportSection::AmountsAsked]),
            certify: false,
        }),
    );
    let port_json = serde_json::to_value(port).unwrap();
    assert_eq!(port_json["items"][0]["report"]["amountsAsked"].as_array().unwrap().len(), 1);
}

#[test]
fn tamper_killer_rejects_mismatched_late_fee_credit_summary() {
    for model in MODELS {
        let x = loan(model, &asked_for(bill_of(model)), json!({}));
        let mut tampered = evaluate_servicing_loan(&x).unwrap();
        tampered.summary.late_fee_credit_cents = 0;
        let cert = verify_servicing_report_invariants(&x, &tampered).unwrap();
        assert_eq!(cert.status, "INVARIANT_FAILED", "{model}: tamper must fail");
        let bill_inv = cert.invariants.iter().find(|i| i.id == "INV_BILL_CONSERVATION").unwrap();
        assert!(!bill_inv.passed, "{model}: INV_BILL_CONSERVATION must catch mismatch");
    }
}
