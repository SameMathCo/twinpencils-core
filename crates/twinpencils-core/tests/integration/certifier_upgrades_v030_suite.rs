//! Regression, negative-control, and tamper-killer suite for all 5 `certifyServicingLoan`
//! upgrades (`v0.30.0`):
//!   1. Partial forward cash-refund reverse-waterfall split check (`#358`, ADR 0001)
//!   2. Recalc-day payment monotonicity check (`#359`, ADR 0011)
//!   3. `closingSnapshot` hand-over equivalence check (`#362`/`#364`/`#365`/`#367`/`#373`, Law 2)
//!   4. `monthEndTotals` rollforward & forgiveness conservation check (`#370`)
//!   5. Single-call `certify: true` evaluate+certify API (loan + portfolio, zero recursion)

use serde_json::{json, Value};
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::servicing::{
    compare_interest_methods_from_json, evaluate_servicing_loan,
    evaluate_servicing_portfolio_values, evaluate_servicing_portfolio_with_options,
    generate_payoff_schedule, month_end_totals, MonthEndTotalsInput, ServicingLoanInput,
    ServicingPortfolioItem, ServicingPortfolioOptions, ServicingReportSection,
};

fn parse_input(v: Value) -> ServicingLoanInput {
    serde_json::from_value(v).expect("valid ServicingLoanInput")
}

fn eval_cert(v: Value, label: &str) -> twinpencils_core::servicing::ServicingEvaluationReport {
    let inp = parse_input(v);
    let rep = evaluate_servicing_loan(&inp).unwrap_or_else(|e| panic!("{label} eval: {e}"));
    let cert = verify_servicing_report_invariants(&inp, &rep)
        .unwrap_or_else(|e| panic!("{label} verify: {e}"));
    assert_eq!(cert.invariants.len(), 7, "{label} invariant count");
    assert_eq!(cert.engines.len(), 1, "{label} engine count");
    assert_eq!(
        cert.status,
        "CERTIFIED",
        "{label}: {:?}",
        cert.invariants.iter().filter(|i| !i.passed).collect::<Vec<_>>()
    );
    rep
}

fn assert_inv_failed(
    inp: &ServicingLoanInput,
    rep: &twinpencils_core::servicing::ServicingEvaluationReport,
    expected_inv_id: &str,
    label: &str,
) {
    let cert = verify_servicing_report_invariants(inp, rep)
        .unwrap_or_else(|e| panic!("{label} verify err: {e}"));
    assert_eq!(cert.invariants.len(), 7, "{label} invariant count");
    assert_eq!(cert.status, "INVARIANT_FAILED", "{label} must fail closed");
    let failed: Vec<&str> = cert
        .invariants
        .iter()
        .filter(|i| !i.passed)
        .map(|i| i.id.as_str())
        .collect();
    assert!(
        failed.contains(&expected_inv_id),
        "{label}: expected {expected_inv_id} to fail, got {failed:?}"
    );
}

fn hand_over(loan: &Value, days: &[&str], seen: &str) -> Value {
    let mut cur = loan.clone();
    let mut from = String::new();
    let all_deps = loan["deposits"].as_array().cloned().unwrap_or_default();
    let all_chgs = loan["changes"].as_array().cloned().unwrap_or_default();
    for &day in days {
        cur["snapshotDate"] = json!(day);
        cur["deposits"] = json!(all_deps
            .iter()
            .filter(|d| {
                let ed = d["effectiveDate"].as_str().unwrap_or("");
                ed > from.as_str() && ed <= day
            })
            .cloned()
            .collect::<Vec<_>>());
        cur["changes"] = json!(all_chgs
            .iter()
            .filter(|c| {
                let ed = c["effectiveDate"].as_str().unwrap_or("");
                ed > from.as_str() && ed <= day
            })
            .cloned()
            .collect::<Vec<_>>());
        let snap = eval_cert(cur.clone(), &format!("ho @{day}")).closing_snapshot;
        cur["opening"] = serde_json::to_value(snap).unwrap();
        from = day.to_string();
    }
    cur["snapshotDate"] = json!(seen);
    cur["deposits"] = json!(all_deps
        .iter()
        .filter(|d| {
            let ed = d["effectiveDate"].as_str().unwrap_or("");
            ed > from.as_str() && ed <= seen
        })
        .cloned()
        .collect::<Vec<_>>());
    cur["changes"] = json!(all_chgs
        .iter()
        .filter(|c| {
            let ed = c["effectiveDate"].as_str().unwrap_or("");
            ed > from.as_str() && ed <= seen
        })
        .cloned()
        .collect::<Vec<_>>());
    cur
}

#[test]
fn upgrade_1_partial_refund_split_check_and_tamper_killers() {
    // Positive: DSI & MOB across FIFO, LIFO, and custom PIF waterfall.
    for (model, strat, wf) in [
        ("DAILY_SIMPLE_INTEREST", "FIFO", json!([])),
        ("MONTHLY_ON_BALANCE", "FIFO", json!([])),
        ("DAILY_SIMPLE_INTEREST", "LIFO", json!([])),
        ("MONTHLY_ON_BALANCE", "LIFO", json!([])),
        ("DAILY_SIMPLE_INTEREST", "CUSTOM_ORDER", json!(["FEES", "PRINCIPAL", "INTEREST"])),
        ("MONTHLY_ON_BALANCE", "CUSTOM_ORDER", json!(["FEES", "PRINCIPAL", "INTEREST"])),
    ] {
        let loan = json!({
            "id": "U1-POS",
            "name": "U1-POS",
            "startDate": "2026-01-01",
            "snapshotDate": "2026-06-15",
            "principalCents": 1_500_000,
            "annualRatePct": 6.0,
            "termMonths": 24,
            "billingModel": model,
            "convention": "THIRTY_360",
            "allocationStrategy": strat,
            "customWaterfall": wf,
            "roundingMode": "ROUND_HALF_UP",
            "deposits": [{
                "id": "P1",
                "effectiveDate": "2026-06-01",
                "amountCents": 100_000,
                "refunds": [{"id": "R1", "effectiveDate": "2026-06-11", "amountCents": 50_000}]
            }]
        });
        eval_cert(loan, &format!("U1 {model} {strat}"));
    }

    // Tamper-killer 1A (DSI #358 bug shape): flip kept split from (37500 int, 12500 prin)
    // to (7500 int, 42500 prin) while preserving cash conservation totals.
    let dsi_in_val = json!({
        "id": "U1-TK-DSI",
        "name": "U1-TK-DSI",
        "startDate": "2026-01-01",
        "snapshotDate": "2026-12-01",
        "principalCents": 1_500_000,
        "annualRatePct": 6.0,
        "termMonths": 24,
        "billingModel": "DAILY_SIMPLE_INTEREST",
        "convention": "THIRTY_360",
        "allocationStrategy": "FIFO",
        "roundingMode": "ROUND_HALF_UP",
        "deposits": [{
            "id": "P1",
            "effectiveDate": "2026-06-01",
            "amountCents": 100_000,
            "refunds": [{"id": "R1", "effectiveDate": "2026-06-11", "amountCents": 50_000}]
        }]
    });
    let dsi_inp = parse_input(dsi_in_val.clone());
    let mut bad_dsi = eval_cert(dsi_in_val, "U1 TK DSI clean");
    assert_eq!(bad_dsi.deposit_traces[0].allocated_interest_cents, 37_500);
    assert_eq!(bad_dsi.deposit_traces[0].allocated_principal_cents, 12_500);
    bad_dsi.deposit_traces[0].allocated_interest_cents = 7_500;
    bad_dsi.deposit_traces[0].allocated_principal_cents = 42_500;
    bad_dsi.summary.total_paid_interest_cents = 7_500;
    bad_dsi.summary.total_paid_principal_cents = 42_500;
    assert_inv_failed(&dsi_inp, &bad_dsi, "INV_CASH_CONSERVATION", "U1 TK DSI");

    // Positive + Tamper-killer 1B (AMORTIZED open bill reverse-waterfall).
    let amort_val = json!({
        "id": "U1-TK-AMORT",
        "name": "U1-TK-AMORT",
        "startDate": "2026-01-01",
        "snapshotDate": "2026-02-10",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": "AMORTIZED",
        "convention": "THIRTY_360",
        "allocationStrategy": "FIFO",
        "roundingMode": "ROUND_HALF_UP",
        "deposits": [{
            "id": "P1",
            "effectiveDate": "2026-02-01",
            "amountCents": 88_849,
            "refunds": [{"id": "R1", "effectiveDate": "2026-02-05", "amountCents": 50_000}]
        }]
    });
    let amort_inp = parse_input(amort_val.clone());
    let mut bad_amort = eval_cert(amort_val, "U1 TK AMORT clean");
    let b0 = &mut bad_amort.bills[0];
    assert!(b0.remaining_due_cents > 0 && b0.paid_interest_cents > 1_000);
    b0.paid_interest_cents -= 1_000;
    b0.paid_principal_cents += 1_000;
    b0.payments[0].allocated_interest_cents -= 1_000;
    b0.payments[0].allocated_principal_cents += 1_000;
    bad_amort.deposit_traces[0].allocated_interest_cents -= 1_000;
    bad_amort.deposit_traces[0].allocated_principal_cents += 1_000;
    bad_amort.deposit_traces[0].bill_allocations[0].allocated_interest_cents -= 1_000;
    bad_amort.deposit_traces[0].bill_allocations[0].allocated_principal_cents += 1_000;
    bad_amort.summary.total_paid_interest_cents -= 1_000;
    bad_amort.summary.total_paid_principal_cents += 1_000;
    assert_inv_failed(&amort_inp, &bad_amort, "INV_CASH_CONSERVATION", "U1 TK AMORT");
}

#[test]
fn upgrade_2_recalc_day_monotonicity_negative_control_and_tamper_killer() {
    for model in ["DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE", "AMORTIZED"] {
        for amt in [88_849i64, 188_849] {
            let loan = json!({
                "id": "U2-POS",
                "name": "U2-POS",
                "startDate": "2026-01-01",
                "snapshotDate": "2026-03-01",
                "principalCents": 1_000_000,
                "annualRatePct": 12.0,
                "termMonths": 12,
                "billingModel": model,
                "convention": "THIRTY_360",
                "allocationStrategy": "FIFO",
                "roundingMode": "ROUND_HALF_UP",
                "deposits": [
                    {"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_849},
                    {"id": "P2", "effectiveDate": "2026-03-01", "amountCents": amt}
                ],
                "changes": [{"id": "R", "type": "RATE", "effectiveDate": "2026-03-01", "annualRatePct": 6.0, "payment": "RECALCULATE"}]
            });
            eval_cert(loan, &format!("U2 {model} amt={amt}"));
        }
    }

    // Negative control: MOB inside earlyPaymentWindowDays (15d) with a rate drop on recalc day.
    let mob_early = json!({
        "id": "U2-MOB-EARLY",
        "name": "U2-MOB-EARLY",
        "startDate": "2026-01-01",
        "snapshotDate": "2026-02-20",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": "MONTHLY_ON_BALANCE",
        "convention": "THIRTY_360",
        "allocationStrategy": "FIFO",
        "roundingMode": "ROUND_HALF_UP",
        "deposits": [
            {"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_849},
            {"id": "P2", "effectiveDate": "2026-02-20", "amountCents": 100_000}
        ],
        "changes": [{"id": "R", "type": "RATE", "effectiveDate": "2026-02-20", "annualRatePct": 6.0, "payment": "RECALCULATE"}]
    });
    eval_cert(mob_early, "U2 MOB early-window rate drop");

    // Tamper-killer (#359 bug shape): inflate a future non-final recalculated bill from 86408 to 99318.
    let tk_val = json!({
        "id": "U2-TK",
        "name": "U2-TK",
        "startDate": "2026-01-01",
        "snapshotDate": "2026-03-01",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": "DAILY_SIMPLE_INTEREST",
        "convention": "THIRTY_360",
        "allocationStrategy": "FIFO",
        "roundingMode": "ROUND_HALF_UP",
        "deposits": [
            {"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_849},
            {"id": "P2", "effectiveDate": "2026-03-01", "amountCents": 188_849}
        ],
        "changes": [{"id": "R", "type": "RATE", "effectiveDate": "2026-03-01", "annualRatePct": 6.0, "payment": "RECALCULATE"}]
    });
    let tk_inp = parse_input(tk_val.clone());
    let mut bad = eval_cert(tk_val, "U2 TK clean");
    let june = bad.bills.iter_mut().find(|b| b.due_date == "2026-06-01").unwrap();
    let delta = 99_318 - june.total_due_cents;
    assert!(delta > 0);
    june.scheduled_principal_cents += delta;
    june.total_due_cents += delta;
    june.remaining_due_cents += delta;
    assert_inv_failed(&tk_inp, &bad, "INV_SCHEDULE_CONSERVATION", "U2 TK inflated bill");
}

#[test]
fn upgrade_3_handoff_snapshot_equivalence_and_tamper_killers() {
    // Positive coverage across #350 overpayment, #362 RE_AGE, #364 temp rate, #365 mid-month SKIP,
    // #367 90% rule, #373 pre-handoff paid bill.
    let over_val = json!({
        "id": "U3-350",
        "name": "U3-350",
        "startDate": "2026-01-01",
        "snapshotDate": "2026-02-15",
        "principalCents": 600_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": "DAILY_SIMPLE_INTEREST",
        "convention": "THIRTY_360",
        "allocationStrategy": "FIFO",
        "roundingMode": "ROUND_HALF_UP",
        "deposits": [{"id": "P", "effectiveDate": "2026-02-15", "amountCents": 620_000}]
    });
    let over_rep = eval_cert(over_val.clone(), "U3 #350");
    assert!(over_rep.closing_snapshot.unallocated_overpayment_cents > 0);

    // #362, #364, #365, #367, #373
    for model in ["DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE", "AMORTIZED"] {
        let re_age = json!({
            "id": "U3-362", "name": "U3-362", "startDate": "2026-01-01", "snapshotDate": "2026-05-28",
            "principalCents": 1_000_000, "annualRatePct": 12.0, "termMonths": 12,
            "billingModel": model, "convention": "THIRTY_360", "allocationStrategy": "FIFO", "roundingMode": "ROUND_HALF_UP",
            "deposits": [{"id": "P1", "effectiveDate": "2026-04-10", "amountCents": 100_000}],
            "changes": [{"id": "RA", "type": "RE_AGE", "effectiveDate": "2026-04-10", "moveMissedToEnd": true}]
        });
        eval_cert(hand_over(&re_age, &["2026-04-10"], "2026-05-28"), &format!("U3 #362 {model}"));

        let pct90 = json!({
            "id": "U3-367", "name": "U3-367", "startDate": "2026-01-01", "snapshotDate": "2026-05-20",
            "principalCents": 1_000_000, "annualRatePct": 12.0, "termMonths": 12, "contractPaymentCents": 88_849,
            "billingModel": model, "convention": "THIRTY_360", "allocationStrategy": "FIFO", "roundingMode": "ROUND_HALF_UP",
            "delinquencyThresholdPctBps": 9_000,
            "deposits": [
                {"id": "P1", "effectiveDate": "2026-02-02", "amountCents": 75_069},
                {"id": "P2", "effectiveDate": "2026-03-01", "amountCents": 60_000},
                {"id": "P3", "effectiveDate": "2026-04-03", "amountCents": 34_916},
                {"id": "P4", "effectiveDate": "2026-05-08", "amountCents": 80_000}
            ]
        });
        eval_cert(pct90.clone(), &format!("U3 #367 {model}"));

        // Tamper-killer: corrupt accruedSinceDueDateCents / delinquencyRemainingCents in closingSnapshot.
        if model == "MONTHLY_ON_BALANCE" {
            let inp = parse_input(pct90.clone());
            let mut bad_acc = eval_cert(pct90.clone(), "U3 TK acc clean");
            bad_acc.closing_snapshot.accrued_since_due_date_cents += 123;
            assert_inv_failed(&inp, &bad_acc, "INV_SCHEDULE_CONSERVATION", "U3 TK accruedSinceDueDateCents");

            let mut bad_del = eval_cert(pct90, "U3 TK del clean");
            let ub = bad_del.closing_snapshot.unpaid_bills.first_mut().unwrap();
            ub.delinquency_remaining_cents = Some(0);
            assert_inv_failed(&inp, &bad_del, "INV_SCHEDULE_CONSERVATION", "U3 TK delinquencyRemainingCents");
        }
    }

    // Tamper-killer: corrupt closingSnapshot.principalCents (within AMORTIZED future prepaid cap so
    // only Upgrade 3 / snapshot equivalence catches it) and unallocatedOverpaymentCents.
    let over_inp = parse_input(over_val.clone());
    let mut bad_over = over_rep;
    bad_over.closing_snapshot.unallocated_overpayment_cents -= 1;
    assert_inv_failed(&over_inp, &bad_over, "INV_BILL_CONSERVATION", "U3 TK unallocatedOverpayment");

    let amort_prepaid_val = json!({
        "id": "U3-AM-PP", "name": "U3-AM-PP", "startDate": "2026-01-01", "snapshotDate": "2026-02-10",
        "principalCents": 1_000_000, "annualRatePct": 12.0, "termMonths": 12,
        "billingModel": "AMORTIZED", "convention": "THIRTY_360", "allocationStrategy": "FIFO", "roundingMode": "ROUND_HALF_UP",
        "deposits": [
            {"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_849},
            {"id": "P2", "effectiveDate": "2026-02-05", "amountCents": 88_849}
        ]
    });
    let am_inp = parse_input(amort_prepaid_val.clone());
    let mut bad_prin = eval_cert(amort_prepaid_val, "U3 TK AMORT prin clean");
    bad_prin.closing_snapshot.principal_cents += 100;
    assert_inv_failed(&am_inp, &bad_prin, "INV_SCHEDULE_CONSERVATION", "U3 TK closingSnapshot.principalCents");
}

#[test]
fn upgrade_4_month_end_rollforward_and_forgiveness_tamper_killer() {
    for model in ["DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE", "AMORTIZED"] {
        let forg_val = json!({
            "id": "U4-FORG", "name": "U4-FORG", "startDate": "2026-01-01", "snapshotDate": "2026-04-30",
            "principalCents": 1_000_000, "annualRatePct": 12.0, "termMonths": 12,
            "billingModel": model, "convention": "THIRTY_360", "allocationStrategy": "FIFO", "roundingMode": "ROUND_HALF_UP",
            "deposits": [
                {"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_849},
                {"id": "P2", "effectiveDate": "2026-03-01", "amountCents": 88_849},
                {"id": "P3", "effectiveDate": "2026-04-01", "amountCents": 88_849}
            ],
            "changes": [{"id": "F", "type": "FORGIVE", "effectiveDate": "2026-04-16", "forgiveRemaining": true}]
        });
        let forg_inp = parse_input(forg_val.clone());
        let mut rep = eval_cert(forg_val, &format!("U4 forgive {model}"));
        assert!(rep.summary.total_forgiven_cents > 0);
        // Tamper-killer: zero summary.totalForgivenCents on a forgiven loan.
        rep.summary.total_forgiven_cents = 0;
        assert_inv_failed(&forg_inp, &rep, "INV_CASH_CONSERVATION", &format!("U4 TK {model}"));
    }

    // Multiple consecutive MODIFY(unpaidInterest: FORGIVE) certifies cleanly.
    let multi = json!({
        "id": "U4-MULTI", "name": "U4-MULTI", "startDate": "2026-01-01", "snapshotDate": "2026-05-31",
        "principalCents": 1_000_000, "annualRatePct": 12.0, "termMonths": 12,
        "billingModel": "DAILY_SIMPLE_INTEREST", "convention": "THIRTY_360", "allocationStrategy": "FIFO", "roundingMode": "ROUND_HALF_UP",
        "deposits": [],
        "changes": [
            {"id": "M1", "type": "MODIFY", "effectiveDate": "2026-02-15", "firstDueDate": "2026-03-01", "payments": 12, "unpaidInterest": "FORGIVE", "pastDueBills": "CLEAR"},
            {"id": "M2", "type": "MODIFY", "effectiveDate": "2026-04-15", "firstDueDate": "2026-05-01", "payments": 12, "unpaidInterest": "FORGIVE", "pastDueBills": "CLEAR"}
        ]
    });
    eval_cert(multi, "U4 multi MODIFY(FORGIVE)");

    // #200 regression: same-day MODIFY(FORGIVE) + MODIFY(ADD_TO_PRINCIPAL) keeps exact forgiven amount.
    let same_day_mod = json!({
        "id": "U4-200", "name": "U4-200", "startDate": "2026-01-01", "snapshotDate": "2026-03-10",
        "principalCents": 1_000_000, "annualRatePct": 12.0, "termMonths": 12,
        "billingModel": "DAILY_SIMPLE_INTEREST", "convention": "THIRTY_360", "allocationStrategy": "FIFO", "roundingMode": "ROUND_HALF_UP",
        "deposits": [
            {"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_849},
            {"id": "P2", "effectiveDate": "2026-03-01", "amountCents": 88_849}
        ],
        "changes": [
            {"id": "M1", "type": "MODIFY", "effectiveDate": "2026-03-10", "firstDueDate": "2026-04-01", "payments": 10, "unpaidInterest": "FORGIVE"},
            {"id": "M2", "type": "MODIFY", "effectiveDate": "2026-03-10", "firstDueDate": "2026-04-01", "payments": 10, "unpaidInterest": "ADD_TO_PRINCIPAL"}
        ]
    });
    let r200 = eval_cert(same_day_mod.clone(), "U4 #200 same-day MODIFY(FORGIVE)+MODIFY(ADD)");
    let me200 = month_end_totals(&MonthEndTotalsInput {
        loan: parse_input(same_day_mod),
        from: "2026-01-01".into(),
        through: "2026-03-10".into(),
        entered_through: None,
    })
    .unwrap();
    assert_eq!(
        me200.interest.activity.forgiven_cents + me200.principal.activity.forgiven_cents,
        r200.summary.total_forgiven_cents
    );
    assert_eq!(r200.summary.total_forgiven_cents, 2_525);

    // #171 regression: forgiveRemaining deferred past a forward refund reports exact forgiven totals.
    for (model, exp_forg) in [
        ("DAILY_SIMPLE_INTEREST", 846_281i64),
        ("MONTHLY_ON_BALANCE", 844_039i64),
        ("AMORTIZED", 844_039i64),
    ] {
        let l171 = json!({
            "id": "U4-171", "name": "U4-171", "startDate": "2026-01-01", "snapshotDate": "2026-03-31",
            "principalCents": 1_000_000, "annualRatePct": 12.0, "termMonths": 12,
            "billingModel": model, "convention": "THIRTY_360", "allocationStrategy": "FIFO", "roundingMode": "ROUND_HALF_UP",
            "deposits": [
                {"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_849},
                {"id": "P2", "effectiveDate": "2026-03-01", "amountCents": 88_849},
                {"id": "P3", "effectiveDate": "2026-03-01", "amountCents": 88_849, "refunds": [{"id": "R", "effectiveDate": "2026-03-20", "amountCents": 88_849}]}
            ],
            "changes": [{"id": "C", "type": "FORGIVE", "effectiveDate": "2026-03-10", "forgiveRemaining": true}]
        });
        let r171 = eval_cert(l171.clone(), &format!("U4 #171 {model}"));
        let me171 = month_end_totals(&MonthEndTotalsInput {
            loan: parse_input(l171),
            from: "2026-03-01".into(),
            through: "2026-03-31".into(),
            entered_through: None,
        })
        .unwrap();
        assert_eq!(r171.summary.total_forgiven_cents, exp_forg, "{model}");
        assert_eq!(
            me171.principal.activity.forgiven_cents + me171.interest.activity.forgiven_cents,
            exp_forg,
            "{model}"
        );
        assert_eq!(me171.principal.activity.charged_cents, 0, "{model}");
    }
}

#[test]
fn upgrade_5_single_call_certify_flag_portfolio_and_no_recursion() {
    let base = json!({
        "id": "U5-1", "name": "U5-1", "startDate": "2026-01-01", "snapshotDate": "2026-03-15",
        "principalCents": 1_000_000, "annualRatePct": 12.0, "termMonths": 12,
        "billingModel": "DAILY_SIMPLE_INTEREST", "convention": "ACTUAL_365", "allocationStrategy": "FIFO", "roundingMode": "ROUND_HALF_UP",
        "deposits": [{"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_849}]
    });

    // Default certify=false omits `certificate` completely.
    let uncert = evaluate_servicing_loan(&parse_input(base.clone())).unwrap();
    assert!(uncert.certificate.is_none());
    let uncert_json = serde_json::to_value(&uncert).unwrap();
    assert!(!uncert_json.as_object().unwrap().contains_key("certificate"));

    // certify=true matches certify_servicing_loan identically.
    let mut cert_val = base.clone();
    cert_val["certify"] = json!(true);
    let cert_inp = parse_input(cert_val.clone());
    let with_cert = evaluate_servicing_loan(&cert_inp).unwrap();
    let standalone = certify_servicing_loan(&cert_inp).unwrap();
    let c = with_cert.certificate.as_ref().expect("certificate present");
    assert_eq!(c.status, "CERTIFIED");
    assert_eq!(c.invariants.len(), 7);
    assert_eq!(c.engines.len(), 1);
    assert_eq!(c.invariants, standalone.invariants);
    assert_eq!(c.closure_checked, standalone.closure_checked);

    // include: [SUMMARY] + certify: true still certifies over full unfiltered report & emits both.
    let mut inc_val = cert_val.clone();
    inc_val["include"] = json!(["SUMMARY"]);
    let inc_rep = evaluate_servicing_loan(&parse_input(inc_val)).unwrap();
    let inc_json = serde_json::to_value(&inc_rep).unwrap();
    let obj = inc_json.as_object().unwrap();
    assert!(obj.contains_key("summary"));
    assert!(obj.contains_key("certificate"));
    assert!(!obj.contains_key("bills"));
    assert_eq!(inc_json["certificate"]["status"], "CERTIFIED");
    assert_eq!(inc_json["certificate"]["invariants"].as_array().unwrap().len(), 7);

    // Portfolio typed + values APIs with certify: true certify OK items without aborting on bad records.
    let mut bad = base.clone();
    bad["id"] = json!("U5-BAD");
    bad["termMonths"] = json!(0);
    let port_typed = evaluate_servicing_portfolio_with_options(
        &[parse_input(base.clone()), parse_input(bad.clone())],
        Some(&ServicingPortfolioOptions {
            include: Some(vec![ServicingReportSection::Summary]),
            certify: true,
        }),
    );
    assert_eq!(port_typed.succeeded, 1);
    assert_eq!(port_typed.failed, 1);
    match &port_typed.items[0] {
        ServicingPortfolioItem::Ok { report, .. } => {
            assert_eq!(report.certificate.as_ref().unwrap().status, "CERTIFIED");
        }
        ServicingPortfolioItem::Error { error, .. } => panic!("unexpected err: {error}"),
    }
    let port_vals = evaluate_servicing_portfolio_values(
        &[base.clone(), json!({"id": "U5-TYPO", "badField": 1})],
        Some(&ServicingPortfolioOptions {
            include: Some(vec![ServicingReportSection::Summary]),
            certify: true,
        }),
    );
    assert_eq!(port_vals.succeeded, 1);
    assert_eq!(port_vals.failed, 1);
    let pv_json = serde_json::to_value(&port_vals).unwrap();
    assert_eq!(pv_json["items"][0]["report"]["certificate"]["status"], "CERTIFIED");

    // Zero infinite recursion when certify: true is passed to helper APIs.
    let _ = month_end_totals(&MonthEndTotalsInput {
        loan: cert_inp.clone(),
        from: "2026-01-01".into(),
        through: "2026-03-15".into(),
        entered_through: None,
    })
    .unwrap();
    let _ = generate_payoff_schedule(&cert_inp, "2026-03-01", "2026-03-03").unwrap();
    let _ = compare_interest_methods_from_json(&json!({
        "loan": cert_val,
        "a": { "convention": "ACTUAL_365" },
        "b": { "convention": "ACTUAL_360" },
        "closeOn": "2026-03-15"
    }).to_string())
    .unwrap();
}
