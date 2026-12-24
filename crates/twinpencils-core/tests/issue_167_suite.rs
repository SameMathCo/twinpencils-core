//! Regression & invariant suite for Issue #167:
//! 1. AMORTIZED: positive `interestAdjustments` paid before a bill receive an added-interest
//!    bill-gap credit so a borrower who pays every bill as asked is never shown late and closes at $0.00.
//! 2. Added-interest credits NEVER pollute `lateFeeCreditCents` or `LATE_FEE_COUNTED_ON_BILL` /
//!    `amountsAsked`, and apply even when `feesCountTowardDelinquency: true`.
//! 3. Refunding a payment that paid added interest cleanly reverses the gap credit with zero ghost credit.
//! 4. Tamper killer proves `certify_servicing_loan` fails closed on false past-due after added interest.

use serde_json::{json, Value};
use twinpencils_core::date::Ymd;
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::servicing::{evaluate_servicing_loan, ServicingLoanInput};

const MODELS: [&str; 3] = ["DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE", "AMORTIZED"];

fn add_days(iso: &str, n: i64) -> String {
    Ymd::parse(iso).unwrap().add_days(n).to_iso()
}

fn loan(model: &str, more: Value) -> ServicingLoanInput {
    let mut v = json!({
        "id": "added",
        "name": "added",
        "startDate": "2026-01-01",
        "snapshotDate": "2026-04-15",
        "principalCents": 1_000_000,
        "annualRateBps": 1200,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": model,
        "convention": "THIRTY_360",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "interestAdjustments": [
            {"id": "correction", "effectiveDate": "2026-03-20", "amountCents": 15_000, "reason": "correction"}
        ],
        "deposits": [],
    });
    if let Some(obj) = more.as_object() {
        for (k, val) in obj {
            v[k] = val.clone();
        }
    }
    serde_json::from_value(v).unwrap()
}

fn paid(months: &[u32]) -> Value {
    json!(months
        .iter()
        .map(|m| json!({"id": format!("p{m}"), "effectiveDate": format!("2026-{m:02}-01"), "amountCents": 88_849}))
        .collect::<Vec<_>>())
}

fn pay_as_asked(base: &ServicingLoanInput) -> (i64, i64) {
    let mut init = base.clone();
    init.snapshot_date = base.start_date.clone();
    init.deposits.clear();
    let dues: Vec<String> = evaluate_servicing_loan(&init)
        .unwrap()
        .bills
        .into_iter()
        .map(|b| b.due_date)
        .collect();
    let mut deps: Vec<Value> = Vec::new();
    let mut max_late = 0i64;
    for due in &dues {
        let mut d_in = base.clone();
        d_in.snapshot_date = due.clone();
        d_in.deposits = serde_json::from_value(json!(deps)).unwrap();
        let asks = evaluate_servicing_loan(&d_in)
            .unwrap()
            .bills
            .into_iter()
            .find(|b| &b.due_date == due)
            .unwrap()
            .remaining_due_cents;
        if asks > 0 {
            deps.push(json!({"id": format!("p{}", deps.len() + 1), "effectiveDate": due, "amountCents": asks}));
        }
        let mut next_in = base.clone();
        next_in.snapshot_date = add_days(due, 1);
        next_in.deposits = serde_json::from_value(json!(deps)).unwrap();
        let rep = evaluate_servicing_loan(&next_in).unwrap();
        max_late = max_late.max(rep.summary.total_past_due_cents);
    }
    let mut end_in = base.clone();
    end_in.snapshot_date = dues.last().unwrap().clone();
    end_in.deposits = serde_json::from_value(json!(deps)).unwrap();
    let left = evaluate_servicing_loan(&end_in).unwrap().summary.payoff_quote_cents;
    (max_late, left)
}

#[test]
fn issue_167_april_paid_as_asked_not_late_and_no_late_fee_pollution() {
    for model in MODELS {
        let input = loan(model, json!({"deposits": paid(&[2, 3, 4])}));
        let rep = evaluate_servicing_loan(&input).unwrap();
        let april = &rep.bills[2];
        assert_eq!(
            (april.total_due_cents, april.remaining_due_cents, april.status.as_str()),
            (88_849, 0, "PAID"),
            "{model}"
        );
        assert_eq!(
            (rep.summary.total_past_due_cents, rep.highlights.days_past_due),
            (0, 0),
            "{model}"
        );
        assert_eq!(rep.summary.late_fee_credit_cents, 0, "{model}: must not pollute lateFeeCreditCents");
        assert!(
            !rep.warnings.iter().any(|w| w.code == "LATE_FEE_COUNTED_ON_BILL"),
            "{model}: must not emit LATE_FEE_COUNTED_ON_BILL for added interest"
        );
        let cert = certify_servicing_loan(&input).unwrap();
        assert_eq!(cert.status, "CERTIFIED", "{model}: {:?}", cert.invariants);
    }
}

#[test]
fn issue_167_pay_as_asked_closes_at_zero_for_all_models_and_dates() {
    for model in MODELS {
        assert_eq!(pay_as_asked(&loan(model, json!({}))), (0, 0), "{model}");
        for eff in ["2026-03-01", "2026-01-10"] {
            let input = loan(
                model,
                json!({
                    "interestAdjustments": [
                        {"id": "c", "effectiveDate": eff, "amountCents": 15_000, "reason": "correction"}
                    ]
                }),
            );
            assert_eq!(pay_as_asked(&input), (0, 0), "{model}, eff={eff}");
        }
    }
}

#[test]
fn issue_167_short_payment_is_150_late_not_300() {
    let mut deps = paid(&[2, 3]).as_array().unwrap().clone();
    deps.push(json!({"id": "p4", "effectiveDate": "2026-04-01", "amountCents": 73_849}));
    for model in MODELS {
        let input = loan(model, json!({"deposits": deps}));
        let rep = evaluate_servicing_loan(&input).unwrap();
        assert_eq!(
            (rep.summary.total_past_due_cents, rep.highlights.days_past_due),
            (15_000, 14),
            "{model}"
        );
        assert_eq!(certify_servicing_loan(&input).unwrap().status, "CERTIFIED", "{model}");
    }
}

#[test]
fn issue_167_keep_dated_fee_works_same_way() {
    for model in MODELS {
        let input = loan(
            model,
            json!({
                "interestAdjustments": [],
                "fees": [{"id": "fee", "effectiveDate": "2026-03-20", "amountCents": 15_000, "kind": "OTHER"}]
            }),
        );
        assert_eq!(pay_as_asked(&input), (0, 0), "{model}");
    }
}

#[test]
fn issue_167_fees_count_toward_delinquency_true_and_large_added_interest() {
    // Even when feesCountTowardDelinquency=true, added interest is NOT a fee.
    let input = loan(
        "AMORTIZED",
        json!({
            "feesCountTowardDelinquency": true,
            "deposits": paid(&[2, 3, 4]),
            "interestAdjustments": [
                {"id": "big", "effectiveDate": "2026-03-20", "amountCents": 85_000, "reason": "big correction"}
            ],
        }),
    );
    let rep = evaluate_servicing_loan(&input).unwrap();
    assert_eq!(
        (rep.summary.total_past_due_cents, rep.highlights.days_past_due),
        (0, 0)
    );
    assert_eq!(rep.summary.late_fee_credit_cents, 0);
    assert_eq!(certify_servicing_loan(&input).unwrap().status, "CERTIFIED");
}

#[test]
fn issue_167_combined_late_fee_and_added_interest_keeps_amounts_asked_clean() {
    let input = loan(
        "AMORTIZED",
        json!({
            "fees": [{"id": "lf", "effectiveDate": "2026-03-15", "amountCents": 2_500, "kind": "LATE"}],
            "deposits": paid(&[2, 3, 4]),
            "amountsAsked": [{
                "id": "a1",
                "date": "2026-04-01",
                "dueDate": "2026-04-01",
                "amountCents": 88_849 - 2_500
            }]
        }),
    );
    let rep = evaluate_servicing_loan(&input).unwrap();
    assert_eq!(rep.summary.late_fee_credit_cents, 2_500, "only the dated late fee belongs here");
    assert_eq!(rep.summary.total_past_due_cents, 0);
    assert_eq!(certify_servicing_loan(&input).unwrap().status, "CERTIFIED");
}

#[test]
fn issue_167_refund_of_payment_that_paid_added_interest_reverses_cleanly() {
    let mut deps = paid(&[2, 3]).as_array().unwrap().clone();
    deps.push(json!({
        "id": "p4",
        "effectiveDate": "2026-04-01",
        "amountCents": 88_849,
        "refunds": [{"id": "r4", "effectiveDate": "2026-04-10", "amountCents": 88_849}]
    }));
    let input = loan("AMORTIZED", json!({"deposits": deps}));
    let rep = evaluate_servicing_loan(&input).unwrap();
    assert_eq!(rep.bills[2].total_paid_cents, 0, "no ghost credit may stay on April after full refund");
    assert_eq!(rep.bills[2].remaining_due_cents, 88_849);
    assert_eq!(rep.highlights.days_past_due, 5);
    assert_eq!(certify_servicing_loan(&input).unwrap().status, "CERTIFIED");
}

#[test]
fn issue_167_150_loan_sweep_never_late_when_paying_as_asked() {
    let mut seed: u64 = 11;
    let mut next_int = |a: i64, b: i64| -> i64 {
        seed = (seed.wrapping_mul(48_271)) % 2_147_483_647;
        let span = (b - a + 1) as u64;
        a + ((seed % span) as i64)
    };
    for i in 0..150 {
        let model = MODELS[i % 3];
        let start = format!("2026-{:02}-{:02}", next_int(1, 12), next_int(1, 28));
        let prin = next_int(20, 400) * 10_000;
        let rate_tenths = next_int(50, 280);
        let term = [6, 12, 18][next_int(0, 2) as usize];
        let conv = ["THIRTY_360", "ACTUAL_365", "ACTUAL_360"][next_int(0, 2) as usize];
        let adj_date = add_days(&start, next_int(1, 120));
        let adj_amt = next_int(500, 20_000);
        let input = loan(
            model,
            json!({
                "startDate": start,
                "principalCents": prin,
                "annualRateBps": rate_tenths * 10,
                "annualRatePct": (rate_tenths as f64) / 10.0,
                "termMonths": term,
                "convention": conv,
                "interestAdjustments": [
                    {"id": "correction", "effectiveDate": adj_date, "amountCents": adj_amt, "reason": "correction"}
                ],
            }),
        );
        assert_eq!(pay_as_asked(&input), (0, 0), "case {i} ({model}) failed");
    }
}

#[test]
fn issue_167_tamper_killer_catches_false_past_due_after_added_interest() {
    let input = loan("AMORTIZED", json!({"deposits": paid(&[2, 3, 4])}));
    let mut rep = evaluate_servicing_loan(&input).unwrap();
    assert_eq!(
        verify_servicing_report_invariants(&input, &rep)
            .unwrap()
            .status,
        "CERTIFIED"
    );
    rep.summary.total_past_due_cents = 15_000;
    rep.highlights.is_past_due = true;
    rep.highlights.days_past_due = 14;
    let cut_p = 15_000.min(rep.bills[2].paid_principal_cents);
    let cut_i = 15_000 - cut_p;
    rep.bills[2].paid_principal_cents -= cut_p;
    rep.bills[2].paid_interest_cents -= cut_i;
    rep.bills[2].total_paid_cents -= 15_000;
    rep.bills[2].remaining_due_cents = 15_000;
    rep.bills[2].days_past_due = 14;
    rep.bills[2].status = "PARTIAL".into();
    let cert = verify_servicing_report_invariants(&input, &rep).unwrap();
    assert_eq!(cert.status, "INVARIANT_FAILED", "verifier must reject false $150 past-due after added interest");
    assert!(
        cert.invariants[0].detail.contains("uncredited dated fees"),
        "expected Check 1b added-interest bound failure, got: {}",
        cert.invariants[0].detail
    );
}
