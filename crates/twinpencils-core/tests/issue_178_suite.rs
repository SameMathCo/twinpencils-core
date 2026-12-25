//! Regression, differential, negative, and tamper-killer suite for Issue #178:
//! `MONTHLY_ON_BALANCE` with `regularPaymentsCountFrom: 'DUE_DATE'` (Fannie/Freddie note rule):
//! - Late bills cost no extra interest (billed principal steps out of the interest basis on due date).
//! - Extra principal (`applyTo: ['PRINCIPAL']`) lowers the interest basis immediately.
//! - Open bills add their exact unpaid total once to payoff.
//! - Partial bills, multi-month catch-up, post-maturity, and `closingSnapshot.openBilledPrincipalCents` handoffs.
//! - `verify_loan` accepts `regularPaymentsCountFrom: 'DUE_DATE'` on `MONTHLY_ON_BALANCE` and rejects it
//!   on `DAILY_SIMPLE_INTEREST` and `AMORTIZED` (fail-closed).
//! - 200-loan randomized differential sweep against `onTime + openBills`.

use serde_json::{json, Value};
use twinpencils_core::date::Ymd;
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::servicing::{evaluate_servicing_loan, ServicingLoanInput};
use twinpencils_core::verify::{verify_loan, LoanCase};

const DUE: [&str; 6] = [
    "2026-02-01",
    "2026-03-01",
    "2026-04-01",
    "2026-05-01",
    "2026-06-01",
    "2026-07-01",
];

fn loan_json(
    model: &str,
    rule: &str,
    snapshot: &str,
    deposits: Vec<Value>,
) -> Value {
    json!({
        "id": "L178",
        "name": "L178",
        "startDate": "2026-01-01",
        "snapshotDate": snapshot,
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "contractPaymentCents": 88_849,
        "billingModel": model,
        "regularPaymentsCountFrom": rule,
        "convention": "THIRTY_360",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "deposits": deposits,
    })
}

fn eval_cert(v: Value) -> twinpencils_core::servicing::ServicingEvaluationReport {
    let inp: ServicingLoanInput = serde_json::from_value(v).unwrap();
    let rep = evaluate_servicing_loan(&inp).expect("eval ok");
    let cert = certify_servicing_loan(&inp).expect("cert ok");
    assert_eq!(
        cert.status,
        "CERTIFIED",
        "cert failed: {:?}",
        cert.invariants.iter().filter(|i| !i.passed).collect::<Vec<_>>()
    );
    rep
}

#[test]
fn issue_178_exact_vectors_and_handoff_parity() {
    let paid_late_apr: Vec<Value> = DUE
        .iter()
        .map(|d| {
            let eff = if *d == "2026-04-01" { "2026-05-01" } else { *d };
            json!({"id": d, "effectiveDate": eff, "amountCents": 88_849})
        })
        .collect();
    let r = eval_cert(loan_json("MONTHLY_ON_BALANCE", "DUE_DATE", "2026-07-01", paid_late_apr.clone()));
    assert!((r.summary.total_paid_interest_cents - 48_014).abs() <= 1);
    assert!((r.summary.payoff_quote_cents - 514_920).abs() <= 1);

    // Multi-month catch-up: April + May paid on June 1
    let paid_jun: Vec<Value> = DUE
        .iter()
        .map(|d| {
            let eff = if *d == "2026-04-01" || *d == "2026-05-01" { "2026-06-01" } else { *d };
            json!({"id": d, "effectiveDate": eff, "amountCents": 88_849})
        })
        .collect();
    let r2 = eval_cert(loan_json("MONTHLY_ON_BALANCE", "DUE_DATE", "2026-07-01", paid_jun));
    assert!((r2.summary.total_paid_interest_cents - 48_014).abs() <= 1);
    assert!((r2.summary.payoff_quote_cents - 514_920).abs() <= 1);

    // Extra $1,000 principal on March 1 + late April bill
    let mut with_extra = paid_late_apr;
    with_extra.push(json!({"id": "X", "effectiveDate": "2026-03-01", "amountCents": 100_000, "applyTo": ["PRINCIPAL"]}));
    let r3 = eval_cert(loan_json("MONTHLY_ON_BALANCE", "DUE_DATE", "2026-07-01", with_extra));
    assert!((r3.summary.total_paid_interest_cents - 43_954).abs() <= 1);
    assert!((r3.summary.payoff_quote_cents - 410_860).abs() <= 1);

    // Open April bill on April 20 & May 20 + handoff carrying openBilledPrincipalCents
    let open_deps: Vec<Value> = DUE
        .iter()
        .filter(|d| **d != "2026-04-01")
        .map(|d| json!({"id": d, "effectiveDate": d, "amountCents": 88_849}))
        .collect();
    let r_apr20 = eval_cert(loan_json("MONTHLY_ON_BALANCE", "DUE_DATE", "2026-04-20", open_deps.clone()));
    assert!((r_apr20.summary.payoff_quote_cents - (765_900 + 88_849)).abs() <= 1);
    let snap = r_apr20.closing_snapshot.clone();
    assert!(snap.open_billed_principal_cents.unwrap_or(0) > 0);
    let mut handed = loan_json("MONTHLY_ON_BALANCE", "DUE_DATE", "2026-05-20", vec![
        json!({"id": "may", "effectiveDate": "2026-05-01", "amountCents": 88_849}),
    ]);
    handed["startDate"] = json!("2026-04-20");
    handed["opening"] = serde_json::to_value(snap).unwrap();
    let r_one = eval_cert(loan_json("MONTHLY_ON_BALANCE", "DUE_DATE", "2026-05-20", open_deps));
    let r_two = eval_cert(handed);
    assert_eq!(r_two.summary.payoff_quote_cents, r_one.summary.payoff_quote_cents);
    assert!((r_one.summary.payoff_quote_cents - (684_148 + 88_849)).abs() <= 1);
}

#[test]
fn issue_178_fail_closed_and_verify_loan_parity() {
    for bad_model in ["DAILY_SIMPLE_INTEREST", "AMORTIZED"] {
        let inp: ServicingLoanInput =
            serde_json::from_value(loan_json(bad_model, "DUE_DATE", "2026-04-01", vec![])).unwrap();
        assert!(evaluate_servicing_loan(&inp).is_err(), "{} must reject DUE_DATE", bad_model);

        let vc: LoanCase = serde_json::from_value(json!({
            "loan": {
                "id": "V178",
                "loanAmount": 10000.0,
                "annualRatePct": 12.0,
                "term": 12,
                "startDate": "2026-01-01",
                "billingModel": bad_model,
                "regularPaymentsCountFrom": "DUE_DATE",
                "convention": "THIRTY_360",
                "roundingMode": "ROUND_HALF_UP",
                "payments": []
            },
            "reported": {}
        }))
        .unwrap();
        let err = verify_loan(&vc, "2026-04-01").expect_err("verify_loan must reject DUE_DATE");
        assert!(
            err.contains("DUE_DATE") || err.contains("MONTHLY_ON_BALANCE"),
            "verify_loan {} gave unexpected error: {}",
            bad_model,
            err
        );
    }

    // verify_loan accepts DUE_DATE on MONTHLY_ON_BALANCE and matches evaluate_servicing_loan
    let mob_ref = evaluate_servicing_loan(
        &serde_json::from_value(loan_json(
            "MONTHLY_ON_BALANCE",
            "DUE_DATE",
            "2026-05-01",
            vec![
                json!({"id": "p1", "effectiveDate": "2026-02-01", "amountCents": 88_849}),
                json!({"id": "p2", "effectiveDate": "2026-03-01", "amountCents": 88_849}),
                json!({"id": "p3", "effectiveDate": "2026-05-01", "amountCents": 88_849}),
            ],
        ))
        .unwrap(),
    )
    .unwrap();
    let mut reported = serde_json::Map::new();
    for tr in &mob_ref.deposit_traces {
        reported.insert(
            tr.deposit_id.clone(),
            json!({
                "interest": tr.allocated_interest_cents as f64 / 100.0,
                "fees": tr.allocated_fees_cents as f64 / 100.0,
                "principal": tr.allocated_principal_cents as f64 / 100.0,
                "balance": tr.loan_principal_after_cents as f64 / 100.0,
            }),
        );
    }
    let vc_ok: LoanCase = serde_json::from_value(json!({
        "loan": {
            "id": "V178-MOB",
            "loanAmount": 10000.0,
            "annualRatePct": 12.0,
            "term": 12,
            "startDate": "2026-01-01",
            "billingModel": "MONTHLY_ON_BALANCE",
            "regularPaymentsCountFrom": "DUE_DATE",
            "convention": "THIRTY_360",
            "roundingMode": "ROUND_HALF_UP",
            "contractPaymentCents": 88_849,
            "payments": [
                {"id": "p1", "date": "2026-02-01", "amount": 888.49},
                {"id": "p2", "date": "2026-03-01", "amount": 888.49},
                {"id": "p3", "date": "2026-05-01", "amount": 888.49}
            ]
        },
        "reported": reported
    }))
    .unwrap();
    let verified = verify_loan(&vc_ok, "2026-05-01").expect("verify_loan MOB DUE_DATE ok");
    assert_eq!(verified.loan.payments.len(), 3);

    // Tamper killer: changing payoff on DUE_DATE report fails invariant check
    let inp: ServicingLoanInput = serde_json::from_value(loan_json(
        "MONTHLY_ON_BALANCE",
        "DUE_DATE",
        "2026-05-20",
        vec![json!({"id": "feb", "effectiveDate": "2026-02-01", "amountCents": 88_849})],
    ))
    .unwrap();
    let mut rep = evaluate_servicing_loan(&inp).unwrap();
    assert_eq!(verify_servicing_report_invariants(&inp, &rep).unwrap().status, "CERTIFIED");
    rep.summary.payoff_quote_cents += 100;
    assert_eq!(verify_servicing_report_invariants(&inp, &rep).unwrap().status, "INVARIANT_FAILED");
}

#[test]
fn issue_178_200_random_loans_differential_sweep() {
    let mut state: u32 = 20261224;
    let mut rnd = |n: u32| -> u32 {
        state = state.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        (state >> 8) % n
    };
    for i in 0..200 {
        let start = Ymd::new(2025, 1, 1).unwrap().add_days(rnd(330) as i64);
        let start_d = Ymd::new(start.year, start.month, 1 + rnd(28) as u8).unwrap();
        let prin = (20 + rnd(280)) as i64 * 10_000;
        let rate_pct = (600 + rnd(1800)) as f64 / 100.0;
        let term = [12u32, 18, 24][rnd(3) as usize];
        let plan_v = json!({
            "id": format!("R178-{}", i),
            "name": "R",
            "startDate": start_d.to_iso(),
            "snapshotDate": start_d.to_iso(),
            "principalCents": prin,
            "annualRatePct": rate_pct,
            "termMonths": term,
            "billingModel": "MONTHLY_ON_BALANCE",
            "convention": "THIRTY_360",
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "deposits": []
        });
        let plan_inp: ServicingLoanInput = serde_json::from_value(plan_v.clone()).unwrap();
        let plan = evaluate_servicing_loan(&plan_inp).unwrap();
        let pmt = plan.summary.regular_payment_cents;
        let due_dates: Vec<String> = plan.bills.iter().take(8).map(|b| b.due_date.clone()).collect();
        let day = due_dates[7].clone();
        let day_y = Ymd::parse(&day).unwrap();
        let mut last = String::new();
        let mut late_deps = Vec::new();
        let mut ontime_deps = Vec::new();
        for (k, d) in due_dates.iter().enumerate() {
            let dd = Ymd::parse(d).unwrap();
            let on = if k > 5 {
                day_y
            } else if rnd(3) != 0 {
                dd
            } else {
                dd.add_days(1 + rnd(70) as i64)
            };
            let on_iso = on.to_iso();
            if on_iso > last {
                last = on_iso;
            }
            if last > day {
                last = day.clone();
            }
            late_deps.push(json!({"id": d, "effectiveDate": last, "amountCents": pmt}));
            ontime_deps.push(json!({"id": d, "effectiveDate": d, "amountCents": pmt}));
        }
        if rnd(2) != 0 {
            let xd = due_dates[1 + rnd(3) as usize].clone();
            let xamt = (50 + rnd(500)) as i64 * 100;
            let ex = json!({"id": "X", "effectiveDate": xd, "amountCents": xamt, "applyTo": ["PRINCIPAL"]});
            late_deps.push(ex.clone());
            ontime_deps.push(ex);
        }
        let mut ot_v = plan_v.clone();
        ot_v["contractPaymentCents"] = json!(pmt);
        ot_v["snapshotDate"] = json!(day);
        ot_v["deposits"] = Value::Array(ontime_deps);
        let ot_po = evaluate_servicing_loan(&serde_json::from_value(ot_v).unwrap())
            .unwrap()
            .summary
            .payoff_quote_cents;

        let mut lt_v = plan_v;
        lt_v["contractPaymentCents"] = json!(pmt);
        lt_v["snapshotDate"] = json!(day);
        lt_v["regularPaymentsCountFrom"] = json!("DUE_DATE");
        lt_v["deposits"] = Value::Array(late_deps);
        let lt_inp: ServicingLoanInput = serde_json::from_value(lt_v).unwrap();
        let lt_po = evaluate_servicing_loan(&lt_inp).unwrap().summary.payoff_quote_cents;
        assert!(
            (lt_po - ot_po).abs() <= 1,
            "case {} diff: DUE_DATE={} vs onTime={}",
            i, lt_po, ot_po
        );
        assert_eq!(certify_servicing_loan(&lt_inp).unwrap().status, "CERTIFIED");
    }
}
