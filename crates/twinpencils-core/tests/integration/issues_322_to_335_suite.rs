//! Targeted regression and tamper-killer suite for Issues #324, #326, and #335.3.

use serde_json::{json, Value};
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::servicing::{evaluate_servicing_loan, ServicingLoanInput};

fn parse_input(v: Value) -> ServicingLoanInput {
    serde_json::from_value(v).expect("valid ServicingLoanInput")
}

#[test]
fn issue_324_tamper_killer_rejects_double_charged_split_last_bill() {
    // $10,000 at 12%, 3 months from 2026-01-01, MOB, THIRTY_360, last bill $3,400.23 due 2026-04-01.
    // Paid early in two parts ($1,000 on Mar 20 and $1,000 on Mar 25).
    let input = parse_input(json!({
        "id": "L324-TK",
        "name": "L324-TK",
        "startDate": "2026-01-01",
        "snapshotDate": "2026-04-01",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 3,
        "billingModel": "MONTHLY_ON_BALANCE",
        "convention": "THIRTY_360",
        "allocationStrategy": "FIFO",
        "roundingMode": "ROUND_HALF_UP",
        "deposits": [
            { "id": "B1", "effectiveDate": "2026-02-01", "amountCents": 340_022 },
            { "id": "B2", "effectiveDate": "2026-03-01", "amountCents": 340_022 },
            { "id": "P1", "effectiveDate": "2026-03-20", "amountCents": 100_000 },
            { "id": "P2", "effectiveDate": "2026-03-25", "amountCents": 100_000 }
        ]
    }));

    let clean = evaluate_servicing_loan(&input).expect("eval");
    assert_eq!(clean.summary.payoff_quote_cents, 140_023);
    let cert = certify_servicing_loan(&input).expect("certify");
    assert_eq!(cert.invariants.len(), 7);
    assert_eq!(cert.status, "CERTIFIED", "{:?}", cert.invariants);

    // Tamper: inflate unpaid accrued interest by +500c (simulating double-charged stub days).
    let mut tampered = clean.clone();
    tampered.summary.accrued_interest_to_snapshot_cents += 500;
    tampered.summary.payoff_quote_cents += 500;
    let t_cert = verify_servicing_report_invariants(&input, &tampered).expect("verify");
    assert_eq!(t_cert.status, "INVARIANT_FAILED");
    assert!(
        t_cert
            .invariants
            .iter()
            .any(|i| i.id == "INV_PAYOFF_CONSERVATION" && !i.passed),
        "Expected INV_PAYOFF_CONSERVATION to reject inflated split-last-bill interest: {:?}",
        t_cert.invariants
    );
}

#[test]
fn issue_326_same_day_credit_with_refund_after_payoff_certifies() {
    // Early payment on Jan 20 paid off same day with two halves; then part of payment refunded on Jan 25.
    let make = |snapshot: &str, refund: bool| {
        let mut deps = vec![
            json!({ "id": "P1", "effectiveDate": "2026-01-20", "amountCents": 503_166 }),
            json!({ "id": "P2", "effectiveDate": "2026-01-20", "amountCents": 503_167 }),
        ];
        if refund {
            deps[1]["refunds"] = json!([
                { "id": "R1", "effectiveDate": "2026-01-25", "amountCents": 200_000 }
            ]);
        }
        parse_input(json!({
            "id": "L326-RF",
            "name": "L326-RF",
            "startDate": "2026-01-01",
            "snapshotDate": snapshot,
            "principalCents": 1_000_000,
            "annualRatePct": 12.0,
            "termMonths": 12,
            "billingModel": "MONTHLY_ON_BALANCE",
            "convention": "THIRTY_360",
            "allocationStrategy": "FIFO",
            "roundingMode": "ROUND_HALF_UP",
            "partialMonths": { "extraPrincipal": "BY_DAYS" },
            "creditUnusedDaysOnPayoff": "SAME_DAY",
            "deposits": deps
        }))
    };

    let day_of = make("2026-01-20", false);
    let r0 = evaluate_servicing_loan(&day_of).expect("day-of eval");
    assert_eq!(r0.summary.payoff_quote_cents, 0);
    let c0 = certify_servicing_loan(&day_of).expect("day-of cert");
    assert_eq!(c0.status, "CERTIFIED", "{:?}", c0.invariants);

    let after_rf = make("2026-01-25", true);
    let r1 = evaluate_servicing_loan(&after_rf).expect("post-refund eval");
    assert!(r1.summary.payoff_quote_cents > 0);
    assert_eq!(r1.summary.total_refunded_cents, 200_000);
    let c1 = certify_servicing_loan(&after_rf).expect("post-refund cert");
    assert_eq!(c1.invariants.len(), 7);
    assert_eq!(c1.status, "CERTIFIED", "{:?}", c1.invariants);
}

#[test]
fn issue_335_item_3_unpaid_bills_preserve_principal_sum_and_certify() {
    let cases: [(&str, Option<Value>, i64); 5] = [
        ("none", None, 1_000_000),
        (
            "SET_ASIDE_100k",
            Some(json!({ "id": "C", "effectiveDate": "2026-05-10", "type": "SET_ASIDE", "principalCents": 100_000 })),
            1_000_000,
        ),
        (
            "SET_ASIDE_no_amt",
            Some(json!({ "id": "C", "effectiveDate": "2026-05-10", "type": "SET_ASIDE" })),
            1_000_000,
        ),
        (
            "FORGIVE_10k",
            Some(json!({ "id": "C", "effectiveDate": "2026-05-10", "type": "FORGIVE", "principalCents": 10_000 })),
            990_000,
        ),
        (
            "TERM_plus_2",
            Some(json!({ "id": "C", "effectiveDate": "2026-05-10", "type": "TERM", "addPayments": 2 })),
            1_000_000,
        ),
    ];

    for model in ["MONTHLY_ON_BALANCE", "DAILY_SIMPLE_INTEREST"] {
        for (label, ch, expected_prin_sum) in &cases {
            let changes = ch.as_ref().map(|c| vec![c.clone()]).unwrap_or_default();
            let input = parse_input(json!({
                "id": format!("L335-{model}-{label}"),
                "name": label,
                "startDate": "2026-01-01",
                "snapshotDate": "2026-05-20",
                "principalCents": 1_000_000,
                "annualRatePct": 12.0,
                "termMonths": 12,
                "contractPaymentCents": 88_849,
                "billingModel": model,
                "convention": "THIRTY_360",
                "allocationStrategy": "FIFO",
                "roundingMode": "ROUND_HALF_UP",
                "deposits": [],
                "changes": changes
            }));
            let rep = evaluate_servicing_loan(&input).expect("eval");
            let sum_p: i64 = rep.bills.iter().map(|b| b.scheduled_principal_cents).sum();
            assert_eq!(sum_p, *expected_prin_sum, "{model} {label}: scheduled principal sum");
            let cert = certify_servicing_loan(&input).expect("cert");
            assert_eq!(cert.invariants.len(), 7);
            assert_eq!(cert.status, "CERTIFIED", "{model} {label}: {:?}", cert.invariants);
        }
    }
}
