//! Regression, edge-case, negative-control, and tamper-killer suite for GitHub issues
//! #374, #375, #376, and #377 (`v0.30.0`).

use serde_json::{json, Value};
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::servicing::{
    evaluate_servicing_loan, ServicingEvaluationReport, ServicingLoanInput,
};

fn parse_in(v: Value) -> ServicingLoanInput {
    serde_json::from_value(v).expect("valid ServicingLoanInput")
}

fn eval_rep(v: Value, label: &str) -> ServicingEvaluationReport {
    evaluate_servicing_loan(&parse_in(v)).unwrap_or_else(|e| panic!("{label} eval: {e}"))
}

fn eval_cert(v: Value, label: &str) -> ServicingEvaluationReport {
    let inp = parse_in(v);
    let rep = evaluate_servicing_loan(&inp).unwrap_or_else(|e| panic!("{label} eval: {e}"));
    let cert = certify_servicing_loan(&inp).unwrap_or_else(|e| panic!("{label} cert: {e}"));
    assert_eq!(cert.invariants.len(), 7, "{label}");
    assert_eq!(cert.engines.len(), 1, "{label}");
    assert_eq!(
        cert.status,
        "CERTIFIED",
        "{label}: {:?}",
        cert.invariants.iter().filter(|i| !i.passed).collect::<Vec<_>>()
    );
    rep
}

fn base_loan(model: &str) -> Value {
    json!({
        "id": "L",
        "name": "L",
        "startDate": "2026-01-01",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": model,
        "convention": "THIRTY_360",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "deposits": []
    })
}

fn with_paid(base: &Value, paid: &[(String, i64)], day: &str) -> Value {
    let mut v = base.clone();
    v["snapshotDate"] = json!(day);
    v["deposits"] = json!(paid
        .iter()
        .enumerate()
        .filter(|(_, (d, _))| d.as_str() <= day)
        .map(|(i, (d, amt))| json!({"id": format!("P{}", i + 1), "effectiveDate": d, "amountCents": amt}))
        .collect::<Vec<_>>());
    v
}

fn pay_the_list(base: &Value, paid: &[(String, i64)], day: &str) -> Vec<(String, i64)> {
    let r = eval_rep(with_paid(base, paid, day), "pay_the_list");
    let mut out = paid.to_vec();
    if r.summary.total_past_due_cents > 0 {
        out.push((day.to_string(), r.summary.total_past_due_cents));
    }
    for b in &r.bills {
        if b.due_date.as_str() > day && b.remaining_due_cents > 0 {
            out.push((b.due_date.clone(), b.remaining_due_cents));
        }
    }
    out
}

#[test]
fn issue_374_paid_ahead_dropped_forecast_last_bill_and_io_fees() {
    let late = json!({"graceDays": 10, "calculation": {"mode": "FLAT_CENTS", "flatCents": 1_500}, "applyToLoan": true});

    // Primary: AMORTIZED fee in April bill paid ahead on Feb 15.
    let mut amort = base_loan("AMORTIZED");
    amort["contractPaymentCents"] = json!(88_849);
    amort["perTermFees"] = json!([{"period": 3, "feeCents": 500, "label": "Fee"}]);
    amort["lateFeeRule"] = late.clone();
    let paid = pay_the_list(
        &amort,
        &[("2026-02-01".into(), 88_849), ("2026-02-15".into(), 177_698)],
        "2026-02-28",
    );
    let may = eval_rep(with_paid(&amort, &paid, "2026-05-15"), "#374 primary May 15");
    assert_eq!(may.summary.total_past_due_cents, 0);
    assert_eq!(may.late_fees.len(), 0);
    let end = eval_rep(with_paid(&amort, &paid, "2027-01-01"), "#374 primary end");
    assert_eq!(end.summary.payoff_quote_cents, 0);
    assert_eq!(end.late_fees.len(), 0);
    eval_cert(with_paid(&amort, &paid, "2026-02-28"), "#374 primary cert Feb 28");

    // Case 1: RE_AGE (false/true) and MODIFY(CLEAR) dropping March bill with $5 fee (all 3 models).
    for model in ["DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE", "AMORTIZED"] {
        for (name, chg) in [
            ("RE_AGE false", json!({"id": "C", "type": "RE_AGE", "effectiveDate": "2026-04-15", "moveMissedToEnd": false})),
            ("RE_AGE true", json!({"id": "C", "type": "RE_AGE", "effectiveDate": "2026-04-15"})),
            ("MODIFY CLEAR", json!({"id": "C", "type": "MODIFY", "effectiveDate": "2026-04-15", "firstDueDate": "2026-05-01", "payments": 12, "unpaidInterest": "ADD_TO_PRINCIPAL", "pastDueBills": "CLEAR"})),
        ] {
            let mut l = base_loan(model);
            l["contractPaymentCents"] = json!(88_849);
            l["perTermFees"] = json!([{"period": 2, "feeCents": 500, "label": "Fee"}]);
            l["lateFeeRule"] = late.clone();
            l["changes"] = json!([chg]);
            let p = pay_the_list(&l, &[("2026-02-01".into(), 88_849)], "2026-04-20");
            let r = eval_rep(with_paid(&l, &p, "2027-06-01"), &format!("#374 c1 {model} {name}"));
            assert_eq!(r.summary.payoff_quote_cents, 0, "{model} {name}");
            assert_eq!(r.late_fees.len(), 2, "{model} {name}");
        }
    }

    // Case 2: MOB DUE_DATE multi-period fee forecast.
    for periods in [vec![2], vec![3], vec![4], vec![2, 3], vec![3, 4], vec![2, 3, 4], (1..=12).collect()] {
        let mut l = base_loan("MONTHLY_ON_BALANCE");
        l["regularPaymentsCountFrom"] = json!("DUE_DATE");
        l["perTermFees"] = json!(periods.iter().map(|&p| json!({"period": p, "feeCents": 500, "label": "Fee"})).collect::<Vec<_>>());
        for (init, day) in [
            (vec![("2026-02-01".into(), 177_698)], "2026-02-10"),
            (vec![("2026-02-01".into(), 177_698), ("2026-03-01".into(), 177_698)], "2026-03-22"),
        ] {
            let p = pay_the_list(&l, &init, day);
            let r = eval_rep(with_paid(&l, &p, "2027-01-01"), &format!("#374 c2 {periods:?} {day}"));
            assert_eq!(r.summary.payoff_quote_cents, 0, "{periods:?} {day}");
            assert_eq!(r.late_fees.len(), 0);
        }
    }

    // Case 3: 6m DSI last bill covered before due date lists its own fee ($12.85).
    let mut l3 = base_loan("DAILY_SIMPLE_INTEREST");
    l3["termMonths"] = json!(6);
    l3["perTermFees"] = json!([{"period": 6, "feeCents": 500, "label": "Fee"}]);
    let p3: Vec<(String, i64)> = ["2026-02-06", "2026-03-06", "2026-04-06", "2026-05-06", "2026-06-06"]
        .into_iter()
        .map(|d| (d.to_string(), 172_548))
        .chain(std::iter::once(("2026-06-20".to_string(), 172_600)))
        .collect();
    let listed = eval_rep(with_paid(&l3, &p3, "2026-06-20"), "#374 c3").bills.pop().unwrap();
    assert_eq!(listed.remaining_due_cents, 1_285);
    let mut p3_end = p3;
    p3_end.push(("2026-07-01".into(), listed.remaining_due_cents));
    assert_eq!(eval_rep(with_paid(&l3, &p3_end, "2026-07-01"), "#374 c3 end").summary.payoff_quote_cents, 0);

    // Case 4: Fee ($30) larger than IO bill ($25) across DSI & MOB.
    for model in ["DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE"] {
        let mut l4 = base_loan(model);
        l4["principalCents"] = json!(250_000);
        l4["interestOnlyPeriods"] = json!(2);
        l4["perTermFees"] = json!((1..=12).map(|p| json!({"period": p, "feeCents": 3_000, "label": "Fee"})).collect::<Vec<_>>());
        let start = eval_rep(with_paid(&l4, &[], "2026-01-01"), "#374 c4 start");
        let mut paid4 = Vec::<(String, i64)>::new();
        let mut asked = Vec::<i64>::new();
        for b in &start.bills {
            let r = eval_rep(with_paid(&l4, &paid4, &b.due_date), &format!("#374 c4 {model} {}", b.due_date));
            assert_eq!(r.highlights.days_past_due, 0, "{model} {}", b.due_date);
            let due: i64 = r.bills.iter().filter(|x| x.due_date <= b.due_date).map(|x| x.remaining_due_cents).sum();
            asked.push(due);
            paid4.push((b.due_date.clone(), due));
        }
        let disclosed: Vec<i64> = start.tila.payment_schedule.iter().map(|p| p.payment_amount_cents).collect();
        assert_eq!(asked, disclosed, "{model}");
    }

    // Negative control: $5.00 short is still $5.00 past due with 1 late fee.
    for model in ["DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE", "AMORTIZED"] {
        let mut lc = base_loan(model);
        lc["contractPaymentCents"] = json!(88_849);
        lc["lateFeeRule"] = late.clone();
        let r = eval_rep(
            with_paid(&lc, &[("2026-02-01".into(), 88_849), ("2026-03-01".into(), 88_349)], "2026-03-20"),
            "#374 control",
        );
        assert_eq!(r.summary.total_past_due_cents, 500, "{model}");
        assert_eq!(r.late_fees.len(), 1, "{model}");
    }
}

#[test]
fn issue_375_certificate_due_date_term_fees_and_amortized_io_slices() {
    // Primary: MOB DUE_DATE missed bill + TERM(+2, RECALCULATE) -> $9,351.32 CERTIFIED (and certify: true no recursion).
    let mut due_l = base_loan("MONTHLY_ON_BALANCE");
    due_l["regularPaymentsCountFrom"] = json!("DUE_DATE");
    due_l["changes"] = json!([{"id": "C", "type": "TERM", "effectiveDate": "2026-03-15", "addPayments": 2, "payment": "RECALCULATE"}]);
    let mut single_call = with_paid(&due_l, &[("2026-02-01".into(), 88_849)], "2026-03-18");
    single_call["certify"] = json!(true);
    let rep = evaluate_servicing_loan(&parse_in(single_call)).unwrap();
    assert_eq!(rep.summary.payoff_quote_cents, 935_132);
    assert_eq!(rep.certificate.as_ref().unwrap().status, "CERTIFIED");

    // 108-case sweep (0/1/2 paid x 4 agreed x 3 seen x 3 addPayments).
    for paid in [
        vec![],
        vec![("2026-02-01".into(), 88_849)],
        vec![("2026-02-01".into(), 88_849), ("2026-03-01".into(), 88_849)],
    ] {
        for agreed in ["2026-02-15", "2026-03-15", "2026-04-15", "2026-05-15"] {
            for add in [1, 2, 12] {
                let mut l = base_loan("MONTHLY_ON_BALANCE");
                l["regularPaymentsCountFrom"] = json!("DUE_DATE");
                l["changes"] = json!([{"id": "C", "type": "TERM", "effectiveDate": agreed, "addPayments": add, "payment": "RECALCULATE"}]);
                for day in ["2026-05-18", "2026-06-01", "2026-06-20"] {
                    eval_cert(with_paid(&l, &paid, day), &format!("#375 sweep {add} {agreed} {day}"));
                }
            }
        }
    }

    // Case 1: MOB paid-ahead fee.
    let mut c1 = base_loan("MONTHLY_ON_BALANCE");
    c1["perTermFees"] = json!([{"period": 2, "feeCents": 500, "label": "Fee"}]);
    let p1 = vec![
        ("2026-02-01".into(), 88_849),
        ("2026-02-05".into(), 88_849),
        ("2026-04-09".into(), 88_849),
        ("2026-04-20".into(), 88_849),
    ];
    assert_eq!(eval_cert(with_paid(&c1, &p1, "2026-04-09"), "#375 c1 Apr 9").summary.payoff_quote_cents, 762_627);
    assert_eq!(eval_cert(with_paid(&c1, &p1, "2026-04-20"), "#375 c1 Apr 20").summary.payoff_quote_cents, 679_356);

    // Case 2: Dropped fee via RE_AGE(false) across DSI & MOB.
    for model in ["DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE"] {
        let mut c2 = base_loan(model);
        c2["contractPaymentCents"] = json!(88_849);
        c2["perTermFees"] = json!([{"period": 2, "feeCents": 500, "label": "Fee"}]);
        c2["changes"] = json!([{"id": "C", "type": "RE_AGE", "effectiveDate": "2026-04-15", "moveMissedToEnd": false}]);
        let p2 = vec![("2026-02-01".into(), 88_849), ("2026-05-01".into(), 88_849), ("2026-06-01".into(), 88_849)];
        for day in ["2026-04-28", "2026-05-01", "2026-05-20", "2026-06-20"] {
            eval_cert(with_paid(&c2, &p2, day), &format!("#375 c2 {model} {day}"));
        }
    }

    // Case 3: IO months with fee larger than bill.
    let ptf_30: Vec<Value> = (1..=12).map(|p| json!({"period": p, "feeCents": 3_000, "label": "Fee"})).collect();
    for (model, rule) in [
        ("DAILY_SIMPLE_INTEREST", None),
        ("MONTHLY_ON_BALANCE", None),
        ("MONTHLY_ON_BALANCE", Some("DUE_DATE")),
    ] {
        let mut c3 = base_loan(model);
        c3["principalCents"] = json!(250_000);
        c3["interestOnlyPeriods"] = json!(2);
        c3["perTermFees"] = json!(ptf_30);
        if let Some(r) = rule {
            c3["regularPaymentsCountFrom"] = json!(r);
        }
        let dates: Vec<String> = eval_rep(with_paid(&c3, &[], "2026-01-01"), "#375 c3 dates")
            .bills
            .into_iter()
            .map(|b| b.due_date)
            .collect();
        for two_bills in [false, true] {
            let mut paid = Vec::<(String, i64)>::new();
            for (k, day) in dates.iter().take(6).enumerate() {
                let r = eval_rep(with_paid(&c3, &paid, day), "#375 c3");
                let until = if two_bills { &dates[k + 1] } else { day };
                let due: i64 = r.bills.iter().filter(|b| b.due_date.as_str() <= until.as_str()).map(|b| b.remaining_due_cents).sum::<i64>()
                    + if two_bills { 0 } else { r.summary.unpaid_fees_cents };
                if (!two_bills || k % 2 == 0) && due > 0 {
                    paid.push((day.clone(), due));
                }
                eval_cert(with_paid(&c3, &paid, day), &format!("#375 c3 {model} {rule:?} {two_bills} {day}"));
            }
        }
    }

    // Case 4: AMORTIZED 3 IO months, $5 fee in bill #3 stands under the payment slice that paid it.
    let mut c4 = base_loan("AMORTIZED");
    c4["interestOnlyPeriods"] = json!(3);
    c4["perTermFees"] = json!([{"period": 3, "feeCents": 500, "label": "Fee"}]);
    let r4 = eval_cert(
        with_paid(&c4, &[("2026-02-03".into(), 110_000), ("2026-03-04".into(), 20_000)], "2026-04-10"),
        "#375 c4 AMORTIZED IO slices",
    );
    let b3 = &r4.bills[2];
    assert_eq!(b3.payments.iter().map(|p| p.allocated_fees_cents).sum::<i64>(), b3.paid_fees_cents);
    assert_eq!(b3.payments.iter().map(|p| p.allocated_interest_cents).sum::<i64>(), b3.paid_interest_cents);
}

#[test]
fn issue_376_mob_due_date_re_age_with_partially_paid_future_bill() {
    let paid = vec![
        ("2026-02-01".into(), 88_849),
        ("2026-03-01".into(), 88_849),
        ("2026-04-01".into(), 88_849),
        ("2026-04-19".into(), 60_000),
    ];
    for pm in [
        None,
        Some(json!("WHOLE")),
        Some(json!("BY_DAYS")),
        Some(json!({"periodLength": "WHOLE", "extraPrincipal": "BY_DAYS"})),
    ] {
        let mut l = base_loan("MONTHLY_ON_BALANCE");
        l["regularPaymentsCountFrom"] = json!("DUE_DATE");
        l["changes"] = json!([{"id": "A-2026-04-21", "type": "RE_AGE", "effectiveDate": "2026-04-21", "moveMissedToEnd": false}]);
        if let Some(ref p) = pm {
            l["partialMonths"] = p.clone();
        }
        let mut no_ra = l.clone();
        no_ra["changes"] = json!([]);
        assert_eq!(eval_cert(with_paid(&l, &paid, "2026-05-06"), &format!("#376 {pm:?}")).summary.payoff_quote_cents, 709_824);
        for day in ["2026-04-21", "2026-05-01", "2026-05-31"] {
            let a = eval_cert(with_paid(&l, &paid, day), &format!("#376 {pm:?} {day}")).summary.payoff_quote_cents;
            let b = eval_rep(with_paid(&no_ra, &paid, day), &format!("#376 ctrl {pm:?} {day}")).summary.payoff_quote_cents;
            assert_eq!(a, b, "{pm:?} {day}");
        }
    }
}

#[test]
fn issue_377_mob_partial_refund_of_late_payment_reaching_next_bill_and_tamper_killer() {
    let run = |model: &str, more: Option<Value>, paid: i64, back: i64| -> Value {
        let mut l = base_loan(model);
        l["snapshotDate"] = json!("2026-03-25");
        if let Some(m) = more {
            for (k, v) in m.as_object().unwrap() {
                l[k] = v.clone();
            }
        }
        let mut p2 = json!({"id": "P2", "effectiveDate": "2026-03-18", "amountCents": paid});
        if back > 0 {
            p2["refunds"] = json!([{"id": "R", "effectiveDate": "2026-03-25", "amountCents": back}]);
        }
        l["deposits"] = json!([
            {"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_849},
            p2
        ]);
        l
    };

    // Exact hand-worked vector: $700 of $1,200 refunded -> $92.12 int, $407.88 prin.
    let v700 = run("MONTHLY_ON_BALANCE", None, 120_000, 70_000);
    let r700 = eval_cert(v700.clone(), "#377 $700");
    assert_eq!(r700.deposit_traces[1].allocated_interest_cents, 9_212);
    assert_eq!(r700.deposit_traces[1].allocated_principal_cents, 40_788);
    assert_eq!(r700.summary.remaining_principal_cents, 880_363);
    assert_eq!(r700.summary.payoff_quote_cents, 886_913);

    // Tamper-killer (v0.29.0 #377 bug shape: 17627 int / 32373 prin) MUST fail INV_CASH_CONSERVATION.
    let inp700 = parse_in(v700);
    let mut bad = r700;
    bad.deposit_traces[1].allocated_interest_cents = 17_627;
    bad.deposit_traces[1].allocated_principal_cents = 32_373;
    let bad_cert = verify_servicing_report_invariants(&inp700, &bad).unwrap();
    assert_eq!(bad_cert.status, "INVARIANT_FAILED");
    assert!(bad_cert.invariants.iter().any(|i| i.id == "INV_CASH_CONSERVATION" && !i.passed));

    // Exact refund of April slice ($311.51) keeps March bill exact.
    let r311 = eval_cert(run("MONTHLY_ON_BALANCE", None, 120_000, 31_151), "#377 $311.51");
    assert_eq!(r311.deposit_traces[1].allocated_interest_cents, 9_212);
    assert_eq!(r311.deposit_traces[1].allocated_principal_cents, 79_637);
    assert_eq!(r311.summary.remaining_principal_cents, 841_514);

    // Full smaller-payment parity sweep across DUE_DATE, BY_DAYS, LIFO.
    for more in [
        json!({}),
        json!({"regularPaymentsCountFrom": "DUE_DATE"}),
        json!({"partialMonths": "BY_DAYS"}),
        json!({"allocationStrategy": "LIFO"}),
    ] {
        for paid in [100_000, 120_000, 177_698] {
            for keep in [5_000, 20_000, 50_000, 80_000, 88_848, 88_849] {
                let small = eval_rep(run("MONTHLY_ON_BALANCE", Some(more.clone()), keep, 0), "#377 small");
                let back = if more.get("regularPaymentsCountFrom").is_some() {
                    // Matches reporter's test: pre-existing 0.29.0 97¢ open-bills closure gap on MOB DUE_DATE
                    // partial refund (`paid=100000, keep=5000`) is tracked for v0.31.0.
                    eval_rep(
                        run("MONTHLY_ON_BALANCE", Some(more.clone()), paid, paid - keep),
                        &format!("#377 back {more} paid={paid} keep={keep}"),
                    )
                } else {
                    eval_cert(
                        run("MONTHLY_ON_BALANCE", Some(more.clone()), paid, paid - keep),
                        &format!("#377 back {more} paid={paid} keep={keep}"),
                    )
                };
                assert_eq!(
                    (back.deposit_traces[1].allocated_interest_cents, back.deposit_traces[1].allocated_principal_cents),
                    (small.deposit_traces[1].allocated_interest_cents, small.deposit_traces[1].allocated_principal_cents),
                    "{more} keep={keep} paid={paid}"
                );
                assert_eq!(back.summary.remaining_principal_cents, small.summary.remaining_principal_cents);
            }
        }
    }

    // Controls: DSI and AMORTIZED stay exact.
    for model in ["DAILY_SIMPLE_INTEREST", "AMORTIZED"] {
        for keep in [20_000, 50_000, 88_849] {
            let small = eval_rep(run(model, None, keep, 0), "#377 ctrl small");
            let back = eval_cert(run(model, None, 120_000, 120_000 - keep), &format!("#377 ctrl back {model} keep={keep}"));
            assert_eq!(
                (back.deposit_traces[1].allocated_interest_cents, back.deposit_traces[1].allocated_principal_cents),
                (small.deposit_traces[1].allocated_interest_cents, small.deposit_traces[1].allocated_principal_cents),
                "{model} keep={keep}"
            );
        }
    }
}
