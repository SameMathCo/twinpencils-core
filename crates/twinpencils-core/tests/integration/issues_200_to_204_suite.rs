//! Regression, grid, cross-model parity, handoff, identity-law, and tamper-killer suite
//! for Issues #200, #201, #202, #203, and #204 ("Running list 8").

use serde_json::{json, Value};
use twinpencils_core::date::Ymd;
use twinpencils_core::formal_proofs::{
    certify_servicing_loan, verify_servicing_report_invariants,
};
use twinpencils_core::servicing::{evaluate_servicing_loan, ServicingLoanInput};

const MODELS: [&str; 3] = ["DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE", "AMORTIZED"];

fn base_loan(model: &str) -> Value {
    json!({
        "id": "L",
        "name": "L",
        "startDate": "2026-01-01",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "contractPaymentCents": 88_849,
        "billingModel": model,
        "convention": "THIRTY_360",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
    })
}

fn paid_feb_mar() -> Vec<Value> {
    vec![
        json!({"id": "2026-02-01 88849", "effectiveDate": "2026-02-01", "amountCents": 88_849}),
        json!({"id": "2026-03-01 88849", "effectiveDate": "2026-03-01", "amountCents": 88_849}),
    ]
}

fn on_day(loan: &Value, day: &str) -> ServicingLoanInput {
    let mut v = loan.clone();
    v["snapshotDate"] = json!(day);
    for key in ["deposits", "changes", "interestAdjustments", "fees", "balanceModifications"] {
        if let Some(arr) = v.get_mut(key).and_then(Value::as_array_mut) {
            arr.retain(|e| {
                e.get("effectiveDate")
                    .and_then(Value::as_str)
                    .is_some_and(|ed| ed <= day)
            });
        }
    }
    serde_json::from_value(v).expect("valid ServicingLoanInput")
}

fn handed_over(loan: &Value, day: &str) -> Value {
    let input = on_day(loan, day);
    let rep = evaluate_servicing_loan(&input).expect("eval for handoff");
    let snap = serde_json::to_value(&rep.closing_snapshot).expect("serialize closingSnapshot");
    let mut next = loan.clone();
    if let Some(obj) = next.as_object_mut() {
        obj.remove("interestOnlyPeriods");
        obj.insert("startDate".into(), json!(day));
        obj.insert("opening".into(), snap.clone());
        obj.insert("principalCents".into(), snap["principalCents"].clone());
        obj.insert("termMonths".into(), snap["paymentsLeft"].clone());
        if let Some(rp) = snap.get("regularPaymentCents").filter(|v| !v.is_null()) {
            obj.insert("contractPaymentCents".into(), rp.clone());
        }
        if let Some(pf) = snap.get("paymentFrequency").filter(|v| !v.is_null()) {
            obj.insert("paymentFrequency".into(), pf.clone());
        }
    }
    for key in ["deposits", "changes", "interestAdjustments", "fees", "balanceModifications"] {
        if let Some(arr) = next.get_mut(key).and_then(Value::as_array_mut) {
            arr.retain(|e| {
                e.get("effectiveDate")
                    .and_then(Value::as_str)
                    .is_some_and(|ed| ed > day)
            });
        }
    }
    next
}

fn assert_certified(loan: &Value, day: &str, ctx: &str) -> twinpencils_core::servicing::ServicingEvaluationReport {
    let input = on_day(loan, day);
    let rep = evaluate_servicing_loan(&input).unwrap_or_else(|e| panic!("{ctx}: eval failed: {e}"));
    let cert = certify_servicing_loan(&input).unwrap_or_else(|e| panic!("{ctx}: cert failed: {e}"));
    assert_eq!(cert.invariants.len(), 7, "{ctx}: ProofCertificateV1 must have strictly 7 invariants");
    let failed: Vec<String> = cert
        .invariants
        .iter()
        .filter(|i| !i.passed)
        .map(|i| format!("{}: {}", i.id, i.detail))
        .collect();
    assert!(failed.is_empty(), "{ctx}: expected CERTIFIED, got {failed:?}");
    rep
}

#[test]
fn issue_200_two_modifies_in_one_month_and_tamper_killer() {
    let unpaid_rules = ["KEEP", "ADD_TO_PRINCIPAL", "FORGIVE"];
    let convs = ["THIRTY_360", "THIRTY_360_US"];
    let mut count = 0usize;
    for model in MODELS {
        for conv in convs {
            for r1 in unpaid_rules {
                for r2 in unpaid_rules {
                    for (d1, d2) in [
                        ("2026-03-01", "2026-03-10"),
                        ("2026-03-10", "2026-03-10"),
                        ("2026-03-05", "2026-03-15"),
                        ("2026-03-01", "2026-03-01"),
                    ] {
                        let mut loan = base_loan(model);
                        loan["convention"] = json!(conv);
                        loan["deposits"] = json!(paid_feb_mar());
                        loan["changes"] = json!([
                            {"id": "M1", "type": "MODIFY", "effectiveDate": d1, "firstDueDate": "2026-04-01", "payments": 10, "unpaidInterest": r1},
                            {"id": "M2", "type": "MODIFY", "effectiveDate": d2, "firstDueDate": "2026-04-01", "payments": 10, "unpaidInterest": r2},
                        ]);
                        assert_certified(&loan, d2, &format!("#200 {model} {conv} {d1}/{d2} {r1}/{r2}"));
                        count += 1;
                    }
                }
            }
        }
    }
    assert_eq!(count, 216);

    // Tamper killers: tampering post-MODIFY bill interest (+3¢, outside ±2¢ rounding tolerance)
    // or payoff (+1¢) MUST fail certification.
    let mut loan = base_loan("AMORTIZED");
    loan["deposits"] = json!(paid_feb_mar());
    loan["changes"] = json!([
        {"id": "M1", "type": "MODIFY", "effectiveDate": "2026-03-05", "firstDueDate": "2026-04-01", "payments": 10, "unpaidInterest": "FORGIVE"},
        {"id": "M2", "type": "MODIFY", "effectiveDate": "2026-03-15", "firstDueDate": "2026-04-01", "payments": 10, "unpaidInterest": "KEEP"},
    ]);
    let input = on_day(&loan, "2026-03-15");
    let mut rep = evaluate_servicing_loan(&input).unwrap();
    rep.bills[2].scheduled_interest_cents += 3;
    let cert = verify_servicing_report_invariants(&input, &rep).expect("verify report");
    assert!(
        cert.invariants.iter().any(|i| !i.passed),
        "#200 tamper killer must reject +3¢ scheduledInterestCents on bill 2"
    );
    let mut rep2 = evaluate_servicing_loan(&input).unwrap();
    rep2.summary.payoff_quote_cents += 1;
    let cert2 = verify_servicing_report_invariants(&input, &rep2).expect("verify report");
    assert!(
        cert2.invariants.iter().any(|i| !i.passed),
        "#200 tamper killer must reject +1¢ payoffQuoteCents"
    );
}

#[test]
fn issue_201_thirty_360_us_semi_monthly_year_grid_is_exact() {
    for pair in [[1u8, 15], [15, 30], [15, 31], [16, 31]] {
        for month in 1u8..=12 {
            for &dd in &pair {
                let eff_d = dd.min(twinpencils_core::date::days_in_month(2025, month));
                let start = Ymd::parse(&format!("2025-{month:02}-{eff_d:02}")).unwrap();
                let end = start.add_months(13, Some(pair[1]));
                let mut loan = json!({
                    "id": "L",
                    "name": "L",
                    "startDate": start.to_iso(),
                    "principalCents": 1_000_000,
                    "annualRatePct": 12.0,
                    "termMonths": 25,
                    "interestOnlyPeriods": 24,
                    "paymentFrequency": "SEMI_MONTHLY",
                    "dueDays": [pair[0], pair[1]],
                    "billingModel": "DAILY_SIMPLE_INTEREST",
                    "convention": "THIRTY_360_US",
                    "roundingMode": "ROUND_HALF_UP",
                    "allocationStrategy": "FIFO",
                    "deposits": [],
                });
                let full = on_day(&loan, &end.to_iso());
                let r0 = evaluate_servicing_loan(&full).unwrap();
                let dues: Vec<String> = r0.bills.iter().take(24).map(|b| b.due_date.clone()).collect();
                let mut deps = Vec::new();
                let mut paid_int = 0i64;
                for d in &dues {
                    let mut cur = loan.clone();
                    cur["deposits"] = json!(deps);
                    let due_amt = evaluate_servicing_loan(&on_day(&cur, d))
                        .unwrap()
                        .bills
                        .iter()
                        .find(|b| b.due_date == *d)
                        .unwrap()
                        .remaining_due_cents;
                    paid_int += due_amt;
                    deps.push(json!({"id": d, "effectiveDate": d, "amountCents": due_amt}));
                }
                loan["deposits"] = json!(deps);
                assert!(
                    (paid_int - 120_000).abs() <= 24,
                    "#201 {pair:?} start={start}: 1yr IO interest {paid_int} vs $1,200.00"
                );
                assert_certified(&loan, &dues[23], &format!("#201 {pair:?} start={start}"));
            }
        }
    }
}

#[test]
fn issue_202_frequency_after_moves_and_skip_across_models() {
    for model in MODELS {
        // FREQUENCY after WAIVED skip: waived days stay free, no double charge.
        let mut loan = base_loan(model);
        loan["deposits"] = json!(paid_feb_mar());
        loan["changes"] = json!([
            {"id": "S", "type": "SKIP", "effectiveDate": "2026-03-05", "dueDate": "2026-04-01", "interest": "WAIVED"},
            {"id": "F", "type": "FREQUENCY", "effectiveDate": "2026-03-10", "paymentFrequency": "SEMI_MONTHLY", "firstDueDate": "2026-04-01"},
        ]);
        let r = assert_certified(&loan, "2026-03-20", &format!("#202 WAIVED+FREQ {model}"));
        // Days 03-01..03-10 are free, 03-10..03-20 accrue (10d on 841514 @ 12% = 2805¢ -> 844319¢).
        assert_eq!(r.summary.payoff_quote_cents, 844_319, "#202 WAIVED+FREQ {model} payoff");

        // FREQUENCY after advance (balanceModifications) + cross-model parity.
        let mut adv = base_loan(model);
        adv["deposits"] = json!(paid_feb_mar());
        adv["balanceModifications"] = json!([
            {"id": "A", "effectiveDate": "2026-03-05", "amountCents": 100_000, "reason": "advance"}
        ]);
        adv["changes"] = json!([
            {"id": "F", "type": "FREQUENCY", "effectiveDate": "2026-03-10", "paymentFrequency": "SEMI_MONTHLY", "firstDueDate": "2026-04-01"},
        ]);
        assert_certified(&adv, "2026-03-20", &format!("#202 ADV+FREQ {model}"));
    }

    // AMORTIZED == DSI parity on FREQ + ADV.
    let mut dsi = base_loan("DAILY_SIMPLE_INTEREST");
    dsi["deposits"] = json!(paid_feb_mar());
    dsi["balanceModifications"] = json!([
        {"id": "A", "effectiveDate": "2026-03-05", "amountCents": 100_000, "reason": "advance"}
    ]);
    dsi["changes"] = json!([
        {"id": "F", "type": "FREQUENCY", "effectiveDate": "2026-03-10", "paymentFrequency": "SEMI_MONTHLY", "firstDueDate": "2026-04-01"},
    ]);
    let mut amo = dsi.clone();
    amo["billingModel"] = json!("AMORTIZED");
    let rd = evaluate_servicing_loan(&on_day(&dsi, "2026-03-20")).unwrap();
    let ra = evaluate_servicing_loan(&on_day(&amo, "2026-03-20")).unwrap();
    assert!(
        (rd.summary.payoff_quote_cents - ra.summary.payoff_quote_cents).abs() <= 1,
        "#202 DSI {} vs AMORTIZED {}",
        rd.summary.payoff_quote_cents,
        ra.summary.payoff_quote_cents
    );
}

#[test]
fn issue_203_frequency_then_skip_and_identity_law_and_modify_handoff() {
    for model in MODELS {
        for freq in ["MONTHLY", "SEMI_MONTHLY"] {
            let mut waived = base_loan(model);
            waived["deposits"] = json!(paid_feb_mar());
            waived["changes"] = json!([
                {"id": "rhythm", "type": "FREQUENCY", "effectiveDate": "2026-03-10", "paymentFrequency": freq, "firstDueDate": "2026-04-01"},
                {"id": "skip", "type": "SKIP", "effectiveDate": "2026-03-25", "dueDate": "2026-04-01", "interest": "WAIVED"},
            ]);
            for day in ["2026-03-25", "2026-03-31", "2026-04-01"] {
                let r = assert_certified(&waived, day, &format!("#203 {model} {freq} WAIVED {day}"));
                assert_eq!(r.summary.payoff_quote_cents, 841_514, "#203 {model} {freq} WAIVED {day}");
            }

            let mut nb = waived.clone();
            nb["changes"][1]["interest"] = json!("NEXT_BILL");
            let mut without = base_loan(model);
            without["deposits"] = json!(paid_feb_mar());
            without["changes"] = json!([nb["changes"][0].clone()]);
            let next_due = if freq == "MONTHLY" { "2026-05-01" } else { "2026-04-16" };
            let r_nb = assert_certified(&nb, "2026-03-25", &format!("#203 {model} {freq} NEXT_BILL"));
            let r_wo = evaluate_servicing_loan(&on_day(&without, "2026-03-25")).unwrap();
            let diff = r_nb.bills.iter().find(|b| b.due_date == next_due).unwrap().total_due_cents
                - r_wo.bills.iter().find(|b| b.due_date == next_due).unwrap().total_due_cents;
            assert!((diff - 8_415).abs() <= 1, "#203 {model} {freq} NEXT_BILL diff={diff}");
        }

        // Identity FREQUENCY no-op law with all 4 SKIP rules.
        for rule in ["WAIVED", "NEXT_BILL", "NEXT_PAYMENTS", "AT_END"] {
            let mut plain = base_loan(model);
            plain["deposits"] = json!(paid_feb_mar());
            plain["changes"] = json!([
                {"id": "skip", "type": "SKIP", "effectiveDate": "2026-03-25", "dueDate": "2026-04-01", "interest": rule}
            ]);
            let mut again = plain.clone();
            again["changes"] = json!([
                {"id": "rhythm", "type": "FREQUENCY", "effectiveDate": "2026-03-10", "paymentFrequency": "MONTHLY", "firstDueDate": "2026-04-01"},
                {"id": "skip", "type": "SKIP", "effectiveDate": "2026-03-25", "dueDate": "2026-04-01", "interest": rule},
            ]);
            for day in ["2026-03-25", "2026-04-01", "2026-05-01"] {
                let p = evaluate_servicing_loan(&on_day(&plain, day)).unwrap().summary.payoff_quote_cents;
                let a = evaluate_servicing_loan(&on_day(&again, day)).unwrap().summary.payoff_quote_cents;
                assert!((p - a).abs() <= 1, "#203 identity {model} {rule} {day}: {a} vs {p}");
            }
        }

        // MODIFY + handoff + SKIP NEXT_BILL parity across all 3 models.
        let mut m = base_loan(model);
        m["deposits"] = json!(paid_feb_mar());
        m["changes"] = json!([
            {"id": "C", "type": "MODIFY", "effectiveDate": "2026-03-10", "firstDueDate": "2026-04-01", "payments": 10},
            {"id": "skip", "type": "SKIP", "effectiveDate": "2026-03-25", "dueDate": "2026-04-01", "interest": "NEXT_BILL"},
        ]);
        let r_one = assert_certified(&m, "2026-03-25", &format!("#203 MODIFY one {model}"));
        let ho = handed_over(&m, "2026-03-20");
        let r_ho = assert_certified(&ho, "2026-03-25", &format!("#203 MODIFY ho {model}"));
        let next_one = r_one.bills.iter().find(|b| b.due_date.as_str() > "2026-04-01").unwrap().total_due_cents;
        let next_ho = r_ho.bills.iter().find(|b| b.due_date.as_str() > "2026-04-01").unwrap().total_due_cents;
        assert!((next_one - next_ho).abs() <= 2, "#203 MODIFY ho {model}: {next_ho} vs {next_one}");
    }
}

#[test]
fn issue_204_items_1_through_11_regressions() {
    // 1. DSI IO paid ahead + handoff on Apr 15
    let mut l1 = base_loan("DAILY_SIMPLE_INTEREST");
    l1["interestOnlyPeriods"] = json!(5);
    l1["deposits"] = json!([
        {"id": "p1", "effectiveDate": "2026-02-01", "amountCents": 10_000},
        {"id": "p2", "effectiveDate": "2026-02-20", "amountCents": 10_000},
        {"id": "p3", "effectiveDate": "2026-03-01", "amountCents": 10_000},
    ]);
    let ho1 = handed_over(&l1, "2026-04-15");
    let may_one = evaluate_servicing_loan(&on_day(&l1, "2026-04-20")).unwrap()
        .bills.into_iter().find(|b| b.due_date == "2026-05-01").unwrap().remaining_due_cents;
    let may_ho = assert_certified(&ho1, "2026-04-20", "#204 #1")
        .bills.into_iter().find(|b| b.due_date == "2026-05-01").unwrap().remaining_due_cents;
    assert_eq!(may_one, 9_786);
    assert_eq!(may_ho, 9_786);

    // 2. MOB moved due date + SET_ASIDE + handoff
    let mut l2 = base_loan("MONTHLY_ON_BALANCE");
    l2["deposits"] = json!(paid_feb_mar());
    l2["changes"] = json!([
        {"id": "due", "type": "DUE_DATE", "effectiveDate": "2026-03-05", "dueDate": "2026-04-01", "newDueDate": "2026-04-15"},
        {"id": "aside", "type": "SET_ASIDE", "effectiveDate": "2026-03-20", "principalCents": 50_000},
    ]);
    for d in ["2026-03-20", "2026-03-25", "2026-04-01"] {
        let r = assert_certified(&handed_over(&l2, d), "2026-04-01", &format!("#204 #2 {d}"));
        assert_eq!(r.summary.payoff_quote_cents, 849_746);
    }

    // 3. SET_ASIDE + MODIFY + handoff across all 3 models (preserves Contract H rule)
    for model in MODELS {
        let mut l3 = base_loan(model);
        l3["deposits"] = json!(paid_feb_mar());
        l3["changes"] = json!([
            {"id": "aside", "type": "SET_ASIDE", "effectiveDate": "2026-03-05", "principalCents": 50_000},
            {"id": "new", "type": "MODIFY", "effectiveDate": "2026-03-10", "firstDueDate": "2026-04-01", "payments": 14, "paymentCents": 80_000},
        ]);
        let tail = |l: &Value| {
            assert_certified(l, "2026-03-20", &format!("#204 #3 {model}"))
                .bills.into_iter().filter(|b| b.due_date.as_str() >= "2027-02-01")
                .map(|b| (b.due_date, b.total_due_cents)).collect::<Vec<_>>()
        };
        assert_eq!(tail(&handed_over(&l3, "2026-03-20")), tail(&l3));
    }

    // 4. DSI interest credit + WAIVED skip + handoff in between
    let mut l4 = base_loan("DAILY_SIMPLE_INTEREST");
    l4["deposits"] = json!(paid_feb_mar());
    l4["interestAdjustments"] = json!([{"id": "credit", "effectiveDate": "2026-03-05", "amountCents": -5_000}]);
    l4["changes"] = json!([{"id": "skip", "type": "SKIP", "effectiveDate": "2026-03-20", "dueDate": "2026-04-01", "interest": "WAIVED"}]);
    for d in ["2026-03-05", "2026-03-10", "2026-03-19"] {
        let r = assert_certified(&handed_over(&l4, d), "2026-04-01", &format!("#204 #4 {d}"));
        assert_eq!(r.summary.payoff_quote_cents, 836_514);
    }

    // 5. 29/30/31 due day + FREQUENCY BI_WEEKLY + handoff across all 3 models
    for day in ["29", "30", "31"] {
        for model in MODELS {
            let mut l5 = base_loan(model);
            l5["startDate"] = json!(format!("2025-12-{day}"));
            l5["deposits"] = json!([
                {"id": "p1", "effectiveDate": format!("2026-01-{day}"), "amountCents": 88_849},
                {"id": "p2", "effectiveDate": "2026-02-28", "amountCents": 88_849},
            ]);
            l5["changes"] = json!([
                {"id": "rhythm", "type": "FREQUENCY", "effectiveDate": "2026-03-10", "paymentFrequency": "BI_WEEKLY", "firstDueDate": format!("2026-03-{day}")}
            ]);
            for back in ["2026-03-10", "2026-03-20", "2026-03-27"] {
                let r = assert_certified(&handed_over(&l5, back), &format!("2026-03-{day}"), &format!("#204 #5 {model} {day} {back}"));
                assert!((r.summary.payoff_quote_cents - 849_929).abs() <= 1);
            }
        }
    }

    // 6. MOB moved due date + refund on Apr 2..14
    for day in ["2026-04-02", "2026-04-05", "2026-04-14", "2026-04-15"] {
        let mut base = base_loan("MONTHLY_ON_BALANCE");
        base["deposits"] = json!([
            paid_feb_mar()[0],
            paid_feb_mar()[1],
            {"id": "second", "effectiveDate": "2026-03-01", "amountCents": 88_849},
        ]);
        base["changes"] = json!([
            {"id": "due", "type": "DUE_DATE", "effectiveDate": "2026-03-10", "dueDate": "2026-04-01", "newDueDate": "2026-04-15", "dueDay": 15}
        ]);
        let mut ref_l = base.clone();
        ref_l["deposits"][2]["refunds"] = json!([{"id": "back", "effectiveDate": day, "amountCents": 88_849}]);
        let rise = assert_certified(&ref_l, day, &format!("#204 #6 {day}")).summary.payoff_quote_cents
            - evaluate_servicing_loan(&on_day(&base, day)).unwrap().summary.payoff_quote_cents;
        assert!((rise - 88_849).abs() <= 2, "#204 #6 {day}: rise={rise}");
    }

    // 8. MOB SET_ASIDE + MODIFY + late fee
    let mut l8 = base_loan("MONTHLY_ON_BALANCE");
    l8["deposits"] = json!(paid_feb_mar());
    l8["fees"] = json!([{"id": "fee", "effectiveDate": "2026-03-16", "amountCents": 1_500, "kind": "LATE"}]);
    l8["changes"] = json!([
        {"id": "aside", "type": "SET_ASIDE", "effectiveDate": "2026-03-05", "principalCents": 30_000},
        {"id": "new", "type": "MODIFY", "effectiveDate": "2026-03-06", "firstDueDate": "2026-04-01", "payments": 16, "paymentCents": 67_028},
    ]);
    assert_certified(&l8, "2026-03-16", "#204 #8");

    // 9. DSI THIRTY_360_US plain loan handed over across first 119 days
    let mut plain = base_loan("DAILY_SIMPLE_INTEREST");
    plain["convention"] = json!("THIRTY_360_US");
    plain["startDate"] = json!("2025-12-10");
    let mut deps = Vec::new();
    for due in ["2026-01-10", "2026-02-10", "2026-03-10"] {
        let mut cur = plain.clone();
        cur["deposits"] = json!(deps);
        let amt = evaluate_servicing_loan(&on_day(&cur, due))
            .unwrap().bills.into_iter().find(|b| b.due_date == due).unwrap().remaining_due_cents;
        deps.push(json!({"id": due, "effectiveDate": due, "amountCents": amt}));
    }
    plain["deposits"] = json!(deps);
    let mut d = Ymd::parse("2025-12-11").unwrap();
    let end = Ymd::parse("2026-04-08").unwrap();
    while d <= end {
        let iso = d.to_iso();
        assert_certified(&handed_over(&plain, &iso), &iso, &format!("#204 #9 {iso}"));
        d = d.add_days(1);
    }

    // 10. SEMI_MONTHLY [15, 31] MODIFY preserves dueDays when firstDueDate matches either day
    for (first, expected) in [
        ("2026-03-31", vec!["03-31", "04-15", "04-30", "05-15", "05-31"]),
        ("2026-04-15", vec!["04-15", "04-30", "05-15", "05-31", "06-15"]),
    ] {
        let mut l10 = base_loan("DAILY_SIMPLE_INTEREST");
        l10["startDate"] = json!("2025-12-31");
        l10["termMonths"] = json!(24);
        l10["contractPaymentCents"] = json!(44_321);
        l10["paymentFrequency"] = json!("SEMI_MONTHLY");
        l10["dueDays"] = json!([15, 31]);
        l10["deposits"] = json!(["2026-01-15", "2026-01-31", "2026-02-15", "2026-02-28", "2026-03-15"]
            .into_iter().map(|day| json!({"id": day, "effectiveDate": day, "amountCents": 44_321})).collect::<Vec<_>>());
        l10["changes"] = json!([{"id": "new", "type": "MODIFY", "effectiveDate": "2026-03-20", "firstDueDate": first, "payments": 20}]);
        let days: Vec<String> = assert_certified(&l10, "2026-03-20", &format!("#204 #10 {first}"))
            .bills.into_iter().filter(|b| b.due_date.as_str() >= first).take(5)
            .map(|b| b.due_date[5..].to_string()).collect();
        assert_eq!(days, expected);
    }

    // 11. THIRTY_360_US Feb 28 -> Mar 31 = 30 days after MODIFY / FREQUENCY
    for model in MODELS {
        for ch in [
            json!({"id": "new", "type": "MODIFY", "effectiveDate": "2026-02-28", "firstDueDate": "2026-03-31", "payments": 10}),
            json!({"id": "new", "type": "FREQUENCY", "effectiveDate": "2026-02-28", "firstDueDate": "2026-03-31", "paymentFrequency": "MONTHLY"}),
        ] {
            let mut l11 = base_loan(model);
            l11["convention"] = json!("THIRTY_360_US");
            l11["startDate"] = json!("2025-12-31");
            l11["deposits"] = json!([
                {"id": "p1", "effectiveDate": "2026-01-31", "amountCents": 88_849},
                {"id": "p2", "effectiveDate": "2026-02-28", "amountCents": 88_849},
            ]);
            l11["changes"] = json!([ch]);
            let r = assert_certified(&l11, "2026-03-31", &format!("#204 #11 {model}"));
            assert_eq!(r.summary.payoff_quote_cents, 849_929);
        }
    }
}
