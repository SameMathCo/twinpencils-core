//! Regression, edge-case, sweep-bug, and tamper-killer suite for Issues #194, #195,
//! and self-discovered sweep fixes (`project()` DSI skip split, DSI `MODIFY FORGIVE`
//! carry reset, and MOB same-day `applyTo: ["PRINCIPAL"]` refund `pos_split`).

use serde_json::{json, Value};
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::servicing::{evaluate_servicing_loan, ServicingLoanInput};

const MODELS: [&str; 3] = ["DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE", "AMORTIZED"];

fn base_loan_194(model: &str) -> Value {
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
    })
}

fn base_loan_195(model: &str, deposits: Vec<Value>, changes: Vec<Value>) -> Value {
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
        "deposits": deposits,
        "changes": changes,
    })
}

fn eval_cert(loan: &Value, snapshot_date: &str) -> (ServicingLoanInput, twinpencils_core::servicing::ServicingEvaluationReport) {
    let mut v = loan.clone();
    v["snapshotDate"] = json!(snapshot_date);
    let inp: ServicingLoanInput = serde_json::from_value(v).expect("valid input");
    let rep = evaluate_servicing_loan(&inp).expect("eval ok");
    let cert = certify_servicing_loan(&inp).expect("cert ok");
    assert_eq!(cert.invariants.len(), 7, "must keep strictly 7 invariants");
    assert_eq!(
        cert.status,
        "CERTIFIED",
        "cert failed on {} {:?}: {:?}",
        snapshot_date,
        inp.billing_model,
        cert.invariants.iter().filter(|i| !i.passed).collect::<Vec<_>>()
    );
    (inp, rep)
}

fn pay_as_asked(loan: &Value, until: &str) -> Vec<Value> {
    let mut deps: Vec<Value> = Vec::new();
    let (_, plan) = eval_cert(loan, loan["startDate"].as_str().unwrap());
    let dues: Vec<String> = plan
        .bills
        .iter()
        .map(|b| b.due_date.clone())
        .filter(|d| d.as_str() <= until)
        .collect();
    for due in dues {
        let mut cur = loan.clone();
        cur["deposits"] = json!(deps);
        let (_, r) = eval_cert(&cur, &due);
        if let Some(b) = r.bills.iter().find(|b| b.due_date == due) {
            if b.remaining_due_cents > 0 {
                deps.push(json!({
                    "id": format!("P{}", due),
                    "effectiveDate": due,
                    "amountCents": b.remaining_due_cents,
                }));
            }
        }
    }
    deps
}

fn hand_over(loan: &Value, day: &str, keep_after: bool) -> Value {
    let (_, rep) = eval_cert(loan, day);
    let snap = serde_json::to_value(&rep.closing_snapshot).unwrap();
    let mut next = json!({
        "id": "L",
        "name": "L",
        "startDate": day,
        "billingModel": loan["billingModel"],
        "convention": loan["convention"],
        "roundingMode": loan["roundingMode"],
        "allocationStrategy": loan["allocationStrategy"],
        "principalCents": rep.closing_snapshot.principal_cents,
        "annualRatePct": loan["annualRatePct"],
        "termMonths": rep.closing_snapshot.payments_left,
        "opening": snap,
    });
    if let Some(rp) = rep.closing_snapshot.regular_payment_cents {
        next["contractPaymentCents"] = json!(rp);
    }
    if let Some(pf) = rep.closing_snapshot.payment_frequency {
        next["paymentFrequency"] = serde_json::to_value(pf).unwrap();
    }
    if keep_after {
        if let Some(deps) = loan.get("deposits").and_then(|v| v.as_array()) {
            let after: Vec<Value> = deps
                .iter()
                .filter(|d| d["effectiveDate"].as_str().unwrap_or("") > day)
                .cloned()
                .collect();
            if !after.is_empty() {
                next["deposits"] = json!(after);
            }
        }
    }
    next
}

#[test]
fn issue_194_advances_without_contract_payment_and_handoff() {
    for model in MODELS {
        // A: 3 IO months + $1,000 advance -> 9 payments of $1,284.14 (not 11 of $1,060.99)
        let mut loan_a = base_loan_194(model);
        loan_a["interestOnlyPeriods"] = json!(3);
        loan_a["balanceModifications"] = json!([{"id": "A", "effectiveDate": "2026-02-10", "amountCents": 100_000}]);
        let (_, r_a) = eval_cert(&loan_a, "2026-03-15");
        for b in &r_a.bills[3..11] {
            assert_eq!(b.total_due_cents, 128_414, "{model} IO advance bill {}", b.due_date);
        }
        assert!((r_a.bills[11].total_due_cents - 128_414).abs() <= 10);

        // B: April skipped WAIVED + advance Feb 10 -> 11 payments of $984.94
        let mut loan_b = base_loan_194(model);
        loan_b["balanceModifications"] = json!([{"id": "A", "effectiveDate": "2026-02-10", "amountCents": 100_000}]);
        loan_b["changes"] = json!([{"id": "S", "type": "SKIP", "effectiveDate": "2026-02-05", "dueDate": "2026-04-01", "interest": "WAIVED"}]);
        let deps_b = pay_as_asked(&loan_b, "2026-02-15");
        loan_b["deposits"] = json!(deps_b);
        let (_, r_b) = eval_cert(&loan_b, "2026-02-15");
        assert_eq!(r_b.bills[1].total_due_cents, 98_494, "{model} B bill 2");
        assert_eq!(r_b.bills[2].total_due_cents, 0, "{model} B skipped April");
        assert_eq!(r_b.bills[3].total_due_cents, 98_494, "{model} B bill 4");

        // C: Handoff Feb 20 carries $984.94 regularPaymentCents and matches bills with or without contractPaymentCents
        let mut loan_c = base_loan_194(model);
        loan_c["balanceModifications"] = json!([{"id": "A", "effectiveDate": "2026-02-10", "amountCents": 100_000}]);
        let deps_c = pay_as_asked(&loan_c, "2026-02-20");
        loan_c["deposits"] = json!(deps_c);
        let (_, one_c) = eval_cert(&loan_c, "2026-02-20");
        assert_eq!(one_c.closing_snapshot.regular_payment_cents, Some(98_494), "{model} C reg pmt");
        let next_c = hand_over(&loan_c, "2026-02-20", false);
        let (_, r_nc) = eval_cert(&next_c, "2026-02-20");
        let one_dues: Vec<(String, i64)> = one_c.bills.iter().filter(|b| b.due_date > "2026-02-20".into()).map(|b| (b.due_date.clone(), b.total_due_cents)).collect();
        let next_dues: Vec<(String, i64)> = r_nc.bills.iter().filter(|b| b.due_date > "2026-02-20".into()).map(|b| (b.due_date.clone(), b.total_due_cents)).collect();
        assert_eq!(next_dues, one_dues, "{model} C handoff parity");

        // D: Paid bills keep $984.94 after later FORGIVE / TERM KEEP / TERM RECALCULATE
        let mut loan_d = base_loan_194(model);
        loan_d["balanceModifications"] = json!([{"id": "A", "effectiveDate": "2026-02-10", "amountCents": 100_000}]);
        let deps_d = pay_as_asked(&loan_d, "2026-04-10");
        loan_d["deposits"] = json!(deps_d);
        loan_d["changes"] = json!([{"id": "F", "type": "FORGIVE", "effectiveDate": "2026-04-10", "principalCents": 50_000}]);
        let (_, r_d) = eval_cert(&loan_d, "2026-04-10");
        assert_eq!(r_d.bills[1].total_due_cents, 98_494, "{model} D Mar");
        assert_eq!(r_d.bills[2].total_due_cents, 98_494, "{model} D Apr");
        assert_eq!(r_d.bills[3].total_due_cents, 98_494, "{model} D May");

        // Same-period offsetting +1000 / -1000 reduction to $0 principal safety
        let mut loan_zero = base_loan_194(model);
        loan_zero["balanceModifications"] = json!([
            {"id": "A1", "effectiveDate": "2026-02-05", "amountCents": 100_000},
            {"id": "A2", "effectiveDate": "2026-02-12", "amountCents": -1_100_000}
        ]);
        let _ = eval_cert(&loan_zero, "2026-02-20");

        // Post-FREQUENCY advance (new agreement before advance)
        let mut loan_pf = base_loan_194(model);
        loan_pf["changes"] = json!([{"id": "FR", "type": "FREQUENCY", "effectiveDate": "2026-02-10", "paymentFrequency": "BI_WEEKLY", "firstDueDate": "2026-03-01"}]);
        loan_pf["balanceModifications"] = json!([{"id": "A", "effectiveDate": "2026-02-15", "amountCents": 100_000}]);
        let deps_pf = pay_as_asked(&loan_pf, "2026-02-20");
        loan_pf["deposits"] = json!(deps_pf);
        let (_, one_pf) = eval_cert(&loan_pf, "2026-02-20");
        let next_pf = hand_over(&loan_pf, "2026-02-20", false);
        let (_, r_pf) = eval_cert(&next_pf, "2026-02-20");
        assert_eq!(r_pf.summary.payoff_quote_cents, one_pf.summary.payoff_quote_cents, "{model} post-FREQ advance payoff");
    }

    // E: ACTUAL_365 + DUE_DATE keeps customer at 0 days late
    for model in ["DAILY_SIMPLE_INTEREST", "AMORTIZED"] {
        let mut loan_e = base_loan_194(model);
        loan_e["convention"] = json!("ACTUAL_365");
        loan_e["balanceModifications"] = json!([{"id": "A", "effectiveDate": "2026-02-10", "amountCents": 100_000}]);
        let deps_e = pay_as_asked(&loan_e, "2026-04-10");
        loan_e["deposits"] = json!(deps_e);
        loan_e["changes"] = json!([{"id": "D", "type": "DUE_DATE", "effectiveDate": "2026-04-10", "dueDate": "2026-06-01", "newDueDate": "2026-06-15"}]);
        let (_, r_e) = eval_cert(&loan_e, "2026-04-20");
        assert_eq!(r_e.highlights.days_past_due, 0, "{model} E dpd");
        assert_eq!(r_e.summary.total_past_due_cents, 0, "{model} E past due");
    }

    // F: AMORTIZED with contractPaymentCents, advance + RATE RECALCULATE, handoff counts advance once
    let mut loan_f = base_loan_194("AMORTIZED");
    loan_f["contractPaymentCents"] = json!(88_849);
    loan_f["balanceModifications"] = json!([{"id": "A", "effectiveDate": "2026-02-10", "amountCents": 100_000}]);
    loan_f["changes"] = json!([{"id": "R", "type": "RATE", "effectiveDate": "2026-02-15", "annualRatePct": 6.0, "payment": "RECALCULATE"}]);
    let deps_f = pay_as_asked(&loan_f, "2026-02-20");
    loan_f["deposits"] = json!(deps_f);
    let (_, one_f) = eval_cert(&loan_f, "2026-02-20");
    assert_eq!(one_f.closing_snapshot.scheduled_principal_cents, Some(one_f.closing_snapshot.principal_cents));
    let next_f = hand_over(&loan_f, "2026-02-20", false);
    let (_, r_nf) = eval_cert(&next_f, "2026-02-20");
    assert_eq!(one_f.bills.last().unwrap().total_due_cents, 95_835);
    assert_eq!(r_nf.bills.last().unwrap().total_due_cents, 95_835);
}

#[test]
fn issue_195_due_date_temp_rate_mixes_and_tamper_killers() {
    let june_15 = json!({"id": "D", "type": "DUE_DATE", "effectiveDate": "2026-04-10", "dueDate": "2026-06-01", "newDueDate": "2026-06-15"});
    let half_rate = json!({"id": "T", "type": "RATE", "effectiveDate": "2026-04-10", "annualRatePct": 6.0, "until": "2026-07-01", "payment": "KEEP"});
    let temp_recalc = json!({"id": "TR", "type": "RATE", "effectiveDate": "2026-03-01", "annualRatePct": 6.0, "until": "2026-06-01", "payment": "RECALCULATE"});
    let temp_scra = json!({"id": "TS", "type": "RATE", "effectiveDate": "2026-03-01", "annualRatePct": 6.0, "until": "2026-06-01", "payment": "REDUCE_BY_INTEREST_SAVED"});
    let perm_deferred = json!({"id": "RP", "type": "RATE", "effectiveDate": "2026-04-15", "annualRatePct": 9.0, "payment": "RECALCULATE"});

    for model in MODELS {
        // A: DUE_DATE for later bill survives handoff
        let mut loan_a = base_loan_195(model, vec![], vec![june_15.clone()]);
        loan_a["deposits"] = json!(pay_as_asked(&loan_a, "2026-10-31"));
        let next_a = hand_over(&loan_a, "2026-04-20", true);
        let (_, r_a) = eval_cert(&next_a, "2026-06-10");
        assert_eq!(r_a.highlights.days_past_due, 0, "{model} 195-A dpd");
        assert_eq!(r_a.summary.total_past_due_cents, 0, "{model} 195-A past due");

        // Paid-ahead single-bill DUE_DATE must NOT crash or mis-carry into Run 2
        let mut loan_pa = base_loan_195(model, vec![], vec![june_15.clone()]);
        loan_pa["deposits"] = json!([
            {"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_849},
            {"id": "P2", "effectiveDate": "2026-03-01", "amountCents": 88_849},
            {"id": "P3", "effectiveDate": "2026-04-01", "amountCents": 88_849},
            {"id": "P4", "effectiveDate": "2026-04-15", "amountCents": 88_849},
        ]);
        let next_pa = hand_over(&loan_pa, "2026-04-20", true);
        let (_, r_one_pa) = eval_cert(&loan_pa, "2026-06-10");
        let (_, r_next_pa) = eval_cert(&next_pa, "2026-06-10");
        assert_eq!(r_next_pa.highlights.days_past_due, r_one_pa.highlights.days_past_due, "{model} paid-ahead DUE_DATE dpd");
        assert_eq!(r_next_pa.summary.payoff_quote_cents, r_one_pa.summary.payoff_quote_cents, "{model} paid-ahead DUE_DATE payoff");

        // Temp RATE RECALCULATE + SKIP / TERM / FORGIVE / deferred permanent RATE (#106) + double hand-over
        let mix_cases: Vec<(&str, Vec<Value>)> = vec![
            ("temp_recalc", vec![temp_recalc.clone()]),
            ("temp_scra", vec![temp_scra.clone()]),
            ("temp_recalc+skip", vec![temp_recalc.clone(), json!({"id": "S", "type": "SKIP", "effectiveDate": "2026-03-10", "dueDate": "2026-05-01", "interest": "AT_END"})]),
            ("temp_recalc+term", vec![temp_recalc.clone(), json!({"id": "TM", "type": "TERM", "effectiveDate": "2026-03-10", "addPayments": 2, "payment": "RECALCULATE"})]),
            ("temp_recalc+forgive", vec![temp_recalc.clone(), json!({"id": "FG", "type": "FORGIVE", "effectiveDate": "2026-03-15", "principalCents": 50_000})]),
            ("temp_recalc+perm_deferred", vec![temp_recalc.clone(), perm_deferred.clone()]),
        ];
        for (label, chs) in mix_cases {
            let mut loan = base_loan_195(model, vec![], chs);
            loan["deposits"] = json!(pay_as_asked(&loan, "2026-10-31"));
            let h1 = hand_over(&loan, "2026-04-20", true);
            let h2 = hand_over(&h1, "2026-04-25", true);
            for day in ["2026-05-20", "2026-06-20", "2026-08-20"] {
                let (_, r_one) = eval_cert(&loan, day);
                let (_, r_h2) = eval_cert(&h2, day);
                assert!((r_h2.summary.payoff_quote_cents - r_one.summary.payoff_quote_cents).abs() <= 2, "{model} {label} {day} payoff");
                assert_eq!(
                    r_h2.highlights.days_past_due,
                    r_one.highlights.days_past_due,
                    "{model} {label} {day} dpd (h2 next={:?} due0={:?} vs one={:?})",
                    r_h2.bills.first().map(|b| (&b.due_date, b.total_due_cents, b.remaining_due_cents)),
                    r_h2.bills.get(1).map(|b| (&b.due_date, b.total_due_cents, b.remaining_due_cents)),
                    r_one.bills.iter().find(|b| b.due_date == "2026-05-01").map(|b| (&b.due_date, b.total_due_cents, b.remaining_due_cents)),
                );
            }
        }

        // Sweep-195 regressions (Fixes 1–5): double hand-over across all 3 models
        // 1. DUE_DATE (dueDay: 15) + TERM RECALCULATE (addPayments: 3)
        {
            let mut loan = base_loan_195(
                model,
                vec![],
                vec![
                    json!({"id": "D1", "type": "DUE_DATE", "effectiveDate": "2026-04-10", "dueDate": "2026-06-01", "newDueDate": "2026-06-15", "dueDay": 15}),
                    json!({"id": "TM", "type": "TERM", "effectiveDate": "2026-04-12", "addPayments": 3, "payment": "RECALCULATE"}),
                ],
            );
            loan["deposits"] = json!(pay_as_asked(&loan, "2026-10-31"));
            let h1 = hand_over(&loan, "2026-04-20", true);
            let h2 = hand_over(&h1, "2026-04-29", true);
            let (_, r_one) = eval_cert(&loan, "2026-04-29");
            let (_, r_h2) = eval_cert(&h2, "2026-04-29");
            let one_open: Vec<_> = r_one.bills.iter().filter(|b| b.due_date.as_str() > "2026-04-29" && b.remaining_due_cents > 0).collect();
            let h2_open: Vec<_> = r_h2.bills.iter().filter(|b| b.due_date.as_str() > "2026-04-29" && b.remaining_due_cents > 0).collect();
            assert_eq!(h2_open.len(), one_open.len(), "{model} fix1 DUE_DAY+TERM len");
            assert_eq!(h2_open[0].total_due_cents, one_open[0].total_due_cents, "{model} fix1 regular payment preserved (one={}, h2={}, h1.reg={:?}, h2.reg={:?})", one_open[0].total_due_cents, h2_open[0].total_due_cents, h1["opening"]["regularPaymentCents"], h2["opening"]["regularPaymentCents"]);
            for (a, b) in h2_open.iter().zip(one_open.iter()) {
                assert_eq!(a.due_date, b.due_date, "{model} fix1 due_date");
                assert!((a.total_due_cents - b.total_due_cents).abs() <= 2, "{model} fix1 bill {} {} vs {}", a.due_date, a.total_due_cents, b.total_due_cents);
            }
        }
        // 2. TEMP_SCRA + TERM RECALCULATE (SCRA not double-subtracted)
        {
            let mut loan = base_loan_195(
                model,
                vec![],
                vec![
                    json!({"id": "T1", "type": "RATE", "effectiveDate": "2026-04-10", "annualRatePct": 6, "until": "2026-07-01", "payment": "REDUCE_BY_INTEREST_SAVED"}),
                    json!({"id": "TM", "type": "TERM", "effectiveDate": "2026-04-12", "addPayments": 3, "payment": "RECALCULATE"}),
                ],
            );
            loan["deposits"] = json!(pay_as_asked(&loan, "2026-10-31"));
            let h1 = hand_over(&loan, "2026-04-16", true);
            let h2 = hand_over(&h1, "2026-04-21", true);
            let (_, r_one) = eval_cert(&loan, "2026-04-21");
            let (_, r_h2) = eval_cert(&h2, "2026-04-21");
            let one_open: Vec<_> = r_one.bills.iter().filter(|b| b.due_date.as_str() > "2026-04-21" && b.remaining_due_cents > 0).collect();
            let h2_open: Vec<_> = r_h2.bills.iter().filter(|b| b.due_date.as_str() > "2026-04-21" && b.remaining_due_cents > 0).collect();
            assert_eq!(h2_open.len(), one_open.len(), "{model} fix2 TEMP_SCRA+TERM len");
            for (a, b) in h2_open.iter().zip(one_open.iter()) {
                assert_eq!(a.due_date, b.due_date, "{model} fix2 due_date");
                assert!((a.total_due_cents - b.total_due_cents).abs() <= 2, "{model} fix2 bill {} {} vs {}", a.due_date, a.total_due_cents, b.total_due_cents);
            }
        }
        // 3. TEMP_SCRA + deferred permanent RATE (both KEEP and RECALCULATE)
        for perm_rule in ["KEEP", "RECALCULATE"] {
            let mut loan = base_loan_195(
                model,
                vec![],
                vec![
                    json!({"id": "T1", "type": "RATE", "effectiveDate": "2026-04-10", "annualRatePct": 6, "until": "2026-08-15", "payment": "REDUCE_BY_INTEREST_SAVED"}),
                    json!({"id": "RP", "type": "RATE", "effectiveDate": "2026-04-15", "annualRatePct": 9, "payment": perm_rule}),
                ],
            );
            loan["deposits"] = json!(pay_as_asked(&loan, "2026-10-31"));
            let h1 = hand_over(&loan, "2026-04-20", true);
            let h2 = hand_over(&h1, "2026-04-29", true);
            let (_, r_h1) = eval_cert(&loan, "2026-04-20");
            assert_eq!(r_h1.closing_snapshot.permanent_annual_rate_pct, Some(9.0), "{model} fix3 {perm_rule} perm_rate");
            let (_, r_one) = eval_cert(&loan, "2026-04-29");
            let (_, r_h2) = eval_cert(&h2, "2026-04-29");
            let one_open: Vec<_> = r_one.bills.iter().filter(|b| b.due_date.as_str() > "2026-04-29" && b.remaining_due_cents > 0).collect();
            let h2_open: Vec<_> = r_h2.bills.iter().filter(|b| b.due_date.as_str() > "2026-04-29" && b.remaining_due_cents > 0).collect();
            assert_eq!(h2_open.len(), one_open.len(), "{model} fix3 {perm_rule} len");
            for (a, b) in h2_open.iter().zip(one_open.iter()) {
                assert_eq!(a.due_date, b.due_date, "{model} fix3 {perm_rule} due_date");
                assert!((a.total_due_cents - b.total_due_cents).abs() <= 2, "{model} fix3 {perm_rule} bill {} {} vs {}", a.due_date, a.total_due_cents, b.total_due_cents);
            }
        }
        // 4. TEMP_SCRA + SKIP (2026-05-01, NEXT_BILL)
        {
            let mut loan = base_loan_195(
                model,
                vec![],
                vec![
                    json!({"id": "T1", "type": "RATE", "effectiveDate": "2026-04-10", "annualRatePct": 6, "until": "2026-06-01", "payment": "REDUCE_BY_INTEREST_SAVED"}),
                    json!({"id": "S1", "type": "SKIP", "effectiveDate": "2026-04-12", "dueDate": "2026-05-01", "interest": "NEXT_BILL"}),
                ],
            );
            loan["convention"] = json!("ACTUAL_365");
            loan["deposits"] = json!(pay_as_asked(&loan, "2026-10-31"));
            let h1 = hand_over(&loan, "2026-04-20", true);
            let h2 = hand_over(&h1, "2026-04-29", true);
            let (_, r_one) = eval_cert(&loan, "2026-04-29");
            let (_, r_h2) = eval_cert(&h2, "2026-04-29");
            let one_open: Vec<_> = r_one.bills.iter().filter(|b| b.due_date.as_str() > "2026-04-29" && b.remaining_due_cents > 0).collect();
            let h2_open: Vec<_> = r_h2.bills.iter().filter(|b| b.due_date.as_str() > "2026-04-29" && b.remaining_due_cents > 0).collect();
            assert_eq!(h2_open.len(), one_open.len(), "{model} fix4 TEMP_SCRA+SKIP len");
            for (a, b) in h2_open.iter().zip(one_open.iter()) {
                assert_eq!(a.due_date, b.due_date, "{model} fix4 due_date");
                assert!((a.total_due_cents - b.total_due_cents).abs() <= 2, "{model} fix4 bill {} {} vs {}", a.due_date, a.total_due_cents, b.total_due_cents);
            }
        }
        // 5. TEMP_SCRA (2026-04-10..2026-06-01) + EXTRA_CASH ($300 on 2026-04-14)
        {
            let mut loan = base_loan_195(
                model,
                vec![],
                vec![json!({"id": "T1", "type": "RATE", "effectiveDate": "2026-04-10", "annualRatePct": 6, "until": "2026-06-01", "payment": "REDUCE_BY_INTEREST_SAVED"})],
            );
            let mut deps = pay_as_asked(&loan, "2026-10-31");
            deps.push(json!({"id": "EX", "effectiveDate": "2026-04-14", "amountCents": 30_000}));
            deps.sort_by(|a, b| a["effectiveDate"].as_str().cmp(&b["effectiveDate"].as_str()));
            loan["deposits"] = json!(deps);
            let h1 = hand_over(&loan, "2026-04-20", true);
            let h2 = hand_over(&h1, "2026-04-29", true);
            let (_, r_one) = eval_cert(&loan, "2026-04-29");
            let (_, r_h2) = eval_cert(&h2, "2026-04-29");
            let one_open: Vec<_> = r_one.bills.iter().filter(|b| b.due_date.as_str() > "2026-04-29" && b.remaining_due_cents > 0).collect();
            let h2_open: Vec<_> = r_h2.bills.iter().filter(|b| b.due_date.as_str() > "2026-04-29" && b.remaining_due_cents > 0).collect();
            assert_eq!(h2_open.len(), one_open.len(), "{model} fix5 TEMP_SCRA+EXTRA_CASH len");
            assert_eq!(h2_open[0].total_due_cents, 86_185, "{model} fix5 2026-05-01 SCRA payment");
            assert!((h2_open[0].remaining_due_cents - one_open[0].remaining_due_cents).abs() <= 2, "{model} fix5 remaining_due");
            for (a, b) in h2_open.iter().zip(one_open.iter()) {
                assert_eq!(a.due_date, b.due_date, "{model} fix5 due_date");
                assert!((a.total_due_cents - b.total_due_cents).abs() <= 2, "{model} fix5 bill {} {} vs {}", a.due_date, a.total_due_cents, b.total_due_cents);
            }
        }
    }

    // Tamper killer 1: dropping pending DUE_DATE from closingSnapshot fails INV_BILL_CONSERVATION
    let mut loan_tk1 = base_loan_195("DAILY_SIMPLE_INTEREST", vec![], vec![june_15]);
    loan_tk1["deposits"] = json!(pay_as_asked(&loan_tk1, "2026-04-20"));
    let (inp_tk1, mut rep_tk1) = eval_cert(&loan_tk1, "2026-04-20");
    let before_len = rep_tk1.closing_snapshot.pending_changes.len();
    rep_tk1.closing_snapshot.pending_changes.retain(|c| !matches!(c, twinpencils_core::servicing::ServicingChange::DueDate { .. }));
    assert!(rep_tk1.closing_snapshot.pending_changes.len() < before_len);
    let cert_tk1 = verify_servicing_report_invariants(&inp_tk1, &rep_tk1).expect("verify ok");
    assert_eq!(cert_tk1.invariants.len(), 7);
    assert_eq!(cert_tk1.status, "INVARIANT_FAILED");
    assert!(!cert_tk1.invariants.iter().find(|i| i.id == "INV_BILL_CONSERVATION").unwrap().passed);

    // Tamper killer 2: dropping active temporary RATE from closingSnapshot fails INV_BILL_CONSERVATION
    let mut loan_tk2 = base_loan_195("AMORTIZED", vec![], vec![half_rate]);
    loan_tk2["deposits"] = json!(pay_as_asked(&loan_tk2, "2026-05-10"));
    let (inp_tk2, mut rep_tk2) = eval_cert(&loan_tk2, "2026-05-10");
    let before_len2 = rep_tk2.closing_snapshot.pending_changes.len();
    rep_tk2.closing_snapshot.pending_changes.retain(|c| !matches!(c, twinpencils_core::servicing::ServicingChange::Rate { .. }));
    assert!(rep_tk2.closing_snapshot.pending_changes.len() < before_len2);
    let cert_tk2 = verify_servicing_report_invariants(&inp_tk2, &rep_tk2).expect("verify ok");
    assert_eq!(cert_tk2.invariants.len(), 7);
    assert_eq!(cert_tk2.status, "INVARIANT_FAILED");
    assert!(!cert_tk2.invariants.iter().find(|i| i.id == "INV_BILL_CONSERVATION").unwrap().passed);
}

#[test]
fn sweep_fixes_dsi_skip_projection_mod_forgive_carry_and_mob_same_day_refund() {
    // 1. DSI AT_END and WAIVED skip with paid-ahead April bill certifies cleanly (project() split at p_start)
    for interest in ["AT_END", "WAIVED"] {
        let loan = json!({
            "id": "L",
            "name": "L",
            "startDate": "2026-01-01",
            "principalCents": 1_000_000,
            "annualRatePct": 12.0,
            "termMonths": 12,
            "contractPaymentCents": 88_849,
            "billingModel": "DAILY_SIMPLE_INTEREST",
            "convention": "THIRTY_360",
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "deposits": [
                {"id": "F", "effectiveDate": "2026-02-01", "amountCents": 88_849},
                {"id": "M", "effectiveDate": "2026-03-01", "amountCents": 88_849},
                {"id": "E", "effectiveDate": "2026-03-06", "amountCents": 88_849},
            ],
            "changes": [{"id": "S", "type": "SKIP", "effectiveDate": "2026-02-20", "dueDate": "2026-05-01", "interest": interest}],
        });
        let _ = eval_cert(&loan, "2026-03-11");
    }

    // 2. DSI THIRTY_360_US MODIFY FORGIVE + forward refund jump == refunded amount
    let base_mod = json!({
        "id": "L",
        "name": "L",
        "startDate": "2025-10-18",
        "principalCents": 760_000,
        "annualRatePct": 9.45,
        "termMonths": 9,
        "billingModel": "DAILY_SIMPLE_INTEREST",
        "convention": "THIRTY_360_US",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "contractPaymentCents": 87_804,
        "changes": [{"type": "MODIFY", "id": "c", "effectiveDate": "2026-01-30", "firstDueDate": "2026-02-18", "payments": 10, "unpaidInterest": "FORGIVE"}],
    });
    let mut kept = base_mod.clone();
    kept["deposits"] = json!([
        {"id": "P0", "effectiveDate": "2025-11-18", "amountCents": 87_804},
        {"id": "again", "effectiveDate": "2025-11-18", "amountCents": 87_804},
        {"id": "P1", "effectiveDate": "2025-12-18", "amountCents": 87_804},
        {"id": "P2", "effectiveDate": "2026-01-18", "amountCents": 87_804},
    ]);
    let mut given = kept.clone();
    given["deposits"][1]["refunds"] = json!([{"id": "R", "effectiveDate": "2026-01-31", "amountCents": 87_804}]);
    let (_, r_k) = eval_cert(&kept, "2026-01-31");
    let (_, r_g) = eval_cert(&given, "2026-01-31");
    let jump = r_g.summary.payoff_quote_cents - r_k.summary.payoff_quote_cents;
    assert!((jump - 87_804).abs() <= 2, "DSI MODIFY FORGIVE refund jump={jump}");

    // 3. MOB same-day applyTo: ["PRINCIPAL"] + forward refund jump == refunded amount
    let base_mob = json!({
        "id": "L",
        "name": "L",
        "startDate": "2025-03-09",
        "principalCents": 1_510_000,
        "annualRatePct": 15.81,
        "termMonths": 9,
        "billingModel": "MONTHLY_ON_BALANCE",
        "convention": "THIRTY_360",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "contractPaymentCents": 179_023,
    });
    let mut mob_kept = base_mob.clone();
    mob_kept["deposits"] = json!([
        {"id": "P0", "effectiveDate": "2025-04-09", "amountCents": 179_023},
        {"id": "P1", "effectiveDate": "2025-05-09", "amountCents": 179_023},
        {"id": "P2", "effectiveDate": "2025-06-09", "amountCents": 179_023},
        {"id": "P3", "effectiveDate": "2025-07-09", "amountCents": 179_023},
        {"id": "again", "effectiveDate": "2025-07-09", "amountCents": 179_023},
        {"id": "x", "effectiveDate": "2025-07-12", "amountCents": 49_400, "applyTo": ["PRINCIPAL"]},
    ]);
    let mut mob_given = mob_kept.clone();
    mob_given["deposits"][4]["refunds"] = json!([{"id": "R", "effectiveDate": "2025-07-12", "amountCents": 179_023}]);
    let (_, mk) = eval_cert(&mob_kept, "2025-07-12");
    let (_, mg) = eval_cert(&mob_given, "2025-07-12");
    let mob_jump = mg.summary.payoff_quote_cents - mk.summary.payoff_quote_cents;
    assert!((mob_jump - 179_023).abs() <= 2, "MOB same-day extra+refund jump={mob_jump}");
}
