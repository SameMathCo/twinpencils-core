//! Permanent regression, sibling-model, `#285` guard, fail-closed bounds,
//! `O(k)` `monthEndTotals`, and tamper-killer suite for Issues #358–#371 (`v0.29.0`).

use serde_json::{json, Value};
use twinpencils_core::formal_proofs::verify_servicing_report_invariants;
use twinpencils_core::servicing::{
    evaluate_servicing_loan, month_end_totals, MonthEndTotalsInput, ServicingLoanInput,
};
use twinpencils_core::MAX_MONETARY_CENTS;

fn parse_input(v: Value) -> ServicingLoanInput {
    serde_json::from_value(v).expect("valid ServicingLoanInput")
}

fn eval_cert(v: Value, label: &str) -> twinpencils_core::servicing::ServicingEvaluationReport {
    let inp = parse_input(v);
    let rep = evaluate_servicing_loan(&inp).unwrap_or_else(|e| panic!("{label} eval: {e}"));
    let cert = verify_servicing_report_invariants(&inp, &rep)
        .unwrap_or_else(|e| panic!("{label} verify: {e}"));
    assert_eq!(cert.invariants.len(), 7, "{label} invariant count");
    assert_eq!(cert.engines.len(), 1, "{label} active verifier only (no dead Verus/Kani stubs)");
    assert_eq!(
        cert.status,
        "CERTIFIED",
        "{label}: {:?}",
        cert.invariants.iter().filter(|i| !i.passed).collect::<Vec<_>>()
    );
    rep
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
        let snap = eval_cert(cur.clone(), &format!("handoff @{day}")).closing_snapshot;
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
fn issue_358_partial_refund_of_late_payment_takes_principal_first() {
    let loan = json!({
        "id": "L358",
        "name": "L358",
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
    let rep = eval_cert(loan, "#358 DSI FIFO");
    assert_eq!(rep.summary.total_paid_interest_cents, 37_500);
    assert_eq!(rep.summary.total_paid_principal_cents, 12_500);
    assert_eq!(rep.summary.remaining_principal_cents, 1_487_500);
    assert_eq!(rep.summary.payoff_quote_cents, 1_532_042);

    // FIFO & LIFO across DSI and MOB vs $500 payment split
    for (model, strat, exp_i, exp_p) in [
        ("DAILY_SIMPLE_INTEREST", "FIFO", 26_333, 23_667),
        ("MONTHLY_ON_BALANCE", "FIFO", 20_000, 30_000),
        ("DAILY_SIMPLE_INTEREST", "LIFO", 26_333, 23_667),
        ("MONTHLY_ON_BALANCE", "LIFO", 20_000, 30_000),
    ] {
        let l = json!({
            "id": "L358B",
            "name": "L358B",
            "startDate": "2026-01-01",
            "snapshotDate": "2026-03-25",
            "principalCents": 1_000_000,
            "annualRatePct": 12.0,
            "termMonths": 12,
            "billingModel": model,
            "convention": "THIRTY_360",
            "allocationStrategy": strat,
            "roundingMode": "ROUND_HALF_UP",
            "deposits": [{
                "id": "P1",
                "effectiveDate": "2026-03-20",
                "amountCents": 150_000,
                "refunds": [{"id": "R1", "effectiveDate": "2026-03-25", "amountCents": 100_000}]
            }]
        });
        let r = eval_cert(l, &format!("#358 {model} {strat}"));
        assert_eq!(r.summary.total_paid_interest_cents, exp_i, "{model}/{strat}");
        assert_eq!(r.summary.total_paid_principal_cents, exp_p, "{model}/{strat}");
    }
}

#[test]
fn issue_359_same_day_extra_payment_on_recalc_day_lowers_payment() {
    for model in ["DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE", "AMORTIZED"] {
        let loan = json!({
            "id": "L359",
            "name": "L359",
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
                {"id": "P2", "effectiveDate": "2026-03-01", "amountCents": 188_849}
            ],
            "changes": [{"id": "R", "type": "RATE", "effectiveDate": "2026-03-01", "annualRatePct": 6.0, "payment": "RECALCULATE"}]
        });
        let rep = eval_cert(loan, &format!("#359 {model}"));
        let june = rep.bills.iter().find(|b| b.due_date == "2026-06-01").unwrap();
        if model == "AMORTIZED" {
            assert_eq!(june.total_due_cents, 86_483, "{model}");
            assert_eq!(rep.bills.last().unwrap().total_due_cents, 86_481, "{model}");
        } else {
            assert_eq!(june.total_due_cents, 86_408, "{model}");
            let exp_last = if model == "DAILY_SIMPLE_INTEREST" { 86_405 } else { 86_406 };
            assert_eq!(rep.bills.last().unwrap().total_due_cents, exp_last, "{model}");
        }

        // Monotonicity sweep: paying more than the bill on recalc day never raises payment.
        let mut prev_pmt = i64::MAX;
        for amt in [88_849i64, 98_849, 138_849, 188_849, 288_849] {
            let sw = json!({
                "id": "L359S",
                "name": "L359S",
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
                "changes": [{"id": "R", "type": "RATE", "effectiveDate": "2026-03-01", "annualRatePct": 8.0, "payment": "RECALCULATE"}]
            });
            let r = eval_cert(sw, &format!("#359 sweep {model} {amt}"));
            let pmt = r.bills.iter().find(|b| b.due_date == "2026-08-01").unwrap().total_due_cents;
            assert!(pmt <= prev_pmt, "{model} amt={amt}: {pmt} > {prev_pmt}");
            prev_pmt = pmt;
        }
    }
}

#[test]
fn issue_360_mob_modify_keep_same_day_payment_no_double_charge() {
    let loan = json!({
        "id": "L360",
        "name": "L360",
        "startDate": "2026-01-01",
        "snapshotDate": "2026-01-26",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": "MONTHLY_ON_BALANCE",
        "convention": "THIRTY_360",
        "allocationStrategy": "FIFO",
        "roundingMode": "ROUND_HALF_UP",
        "deposits": [{"id": "P1", "effectiveDate": "2026-01-25", "amountCents": 100_000}],
        "changes": [{"id": "M", "type": "MODIFY", "effectiveDate": "2026-01-25", "firstDueDate": "2026-03-01", "payments": 10, "pastDueBills": "KEEP"}]
    });
    let rep = eval_cert(loan, "#360 March 1");
    assert_eq!(rep.summary.payoff_quote_cents, 910_000);
    assert_eq!(rep.bills[0].total_due_cents, 96_080);
    assert_eq!(rep.bills.last().unwrap().total_due_cents, 96_076);

    // Comment 1 guard: interest_charged_to >= mv.first_due (first new bill Feb 1).
    let feb = json!({
        "id": "L360C1",
        "name": "L360C1",
        "startDate": "2026-01-01",
        "snapshotDate": "2026-01-26",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": "MONTHLY_ON_BALANCE",
        "convention": "THIRTY_360",
        "allocationStrategy": "FIFO",
        "roundingMode": "ROUND_HALF_UP",
        "deposits": [{"id": "P1", "effectiveDate": "2026-01-25", "amountCents": 100_000}],
        "changes": [{"id": "M", "type": "MODIFY", "effectiveDate": "2026-01-25", "firstDueDate": "2026-02-01", "payments": 10, "pastDueBills": "KEEP"}]
    });
    let r2 = eval_cert(feb, "#360 Comment 1 Feb 1");
    assert_eq!(r2.summary.payoff_quote_cents, 910_000);
    assert_eq!(r2.bills[0].total_due_cents, 95_128);
}

#[test]
fn issue_361_mob_due_date_re_age_smooth_payoff_and_285_guard() {
    for partial in ["WHOLE", "BY_DAYS"] {
        let base = |snap: &str| json!({
            "id": "L361",
            "name": "L361",
            "startDate": "2026-01-01",
            "snapshotDate": snap,
            "principalCents": 1_000_000,
            "annualRatePct": 12.0,
            "termMonths": 12,
            "billingModel": "MONTHLY_ON_BALANCE",
            "regularPaymentsCountFrom": "DUE_DATE",
            "partialMonths": partial,
            "convention": "THIRTY_360",
            "allocationStrategy": "FIFO",
            "roundingMode": "ROUND_HALF_UP",
            "deposits": [],
            "changes": [{"id": "RA", "type": "RE_AGE", "effectiveDate": "2026-04-10", "moveMissedToEnd": false}]
        });
        assert_eq!(eval_cert(base("2026-04-09"), "#361 Apr 9").summary.payoff_quote_cents, 1_029_657);
        assert_eq!(eval_cert(base("2026-04-10"), "#361 Apr 10").summary.payoff_quote_cents, 1_029_910);
        assert_eq!(eval_cert(base("2026-04-30"), "#361 Apr 30").summary.payoff_quote_cents, 1_036_577);
        assert_eq!(eval_cert(base("2026-05-01"), "#361 May 1").summary.payoff_quote_cents, 1_036_910);
        assert_eq!(eval_cert(base("2026-06-01"), "#361 Jun 1").summary.payoff_quote_cents, 1_046_391);
    }

    // moveMissedToEnd: true certifies cleanly from RE_AGE day onward.
    let re_true = json!({
        "id": "L361T",
        "name": "L361T",
        "startDate": "2025-11-01",
        "snapshotDate": "2026-02-20",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": "MONTHLY_ON_BALANCE",
        "regularPaymentsCountFrom": "DUE_DATE",
        "convention": "THIRTY_360",
        "allocationStrategy": "FIFO",
        "roundingMode": "ROUND_HALF_UP",
        "deposits": [],
        "changes": [{"id": "RA", "type": "RE_AGE", "effectiveDate": "2026-02-16", "moveMissedToEnd": true}]
    });
    eval_cert(re_true, "#361 moveMissedToEnd true");

    // #285 post-maturity DUE_DATE + RE_AGE(true) guard across WHOLE & BY_DAYS: smooth payoff & CERTIFIED.
    for partial in ["WHOLE", "BY_DAYS"] {
        let pm = |snap: &str| json!({
            "id": "L361PM",
            "name": "L361PM",
            "startDate": "2025-01-01",
            "snapshotDate": snap,
            "principalCents": 500_000,
            "annualRatePct": 12.0,
            "termMonths": 12,
            "billingModel": "MONTHLY_ON_BALANCE",
            "regularPaymentsCountFrom": "DUE_DATE",
            "partialMonths": partial,
            "convention": "THIRTY_360",
            "allocationStrategy": "FIFO",
            "roundingMode": "ROUND_HALF_UP",
            "deposits": [],
            "changes": [{"id": "RA", "type": "RE_AGE", "effectiveDate": "2026-03-15", "moveMissedToEnd": true}]
        });
        let q14 = eval_cert(pm("2026-03-14"), &format!("#361 #285 {partial} Mar 14")).summary.payoff_quote_cents;
        let q15 = eval_cert(pm("2026-03-15"), &format!("#361 #285 {partial} Mar 15")).summary.payoff_quote_cents;
        let q01 = eval_cert(pm("2026-04-01"), &format!("#361 #285 {partial} Apr 1")).summary.payoff_quote_cents;
        let q_end = eval_cert(pm("2026-04-15"), &format!("#361 #285 {partial} Apr 15")).summary.payoff_quote_cents;
        assert_eq!(q14, 545_260, "{partial} Mar 14");
        assert!(q15 >= q14 && q15 - q14 <= 200, "{partial} Mar 14->15 smooth: {q14} -> {q15}");
        assert!(q01 > q15 && q_end > q01, "{partial} monotonic: {q15} -> {q01} -> {q_end}");
    }
}

#[test]
fn issue_362_same_day_payment_on_re_age_day_handoff_parity() {
    for (model, exp_last, exp_last_due) in [
        ("MONTHLY_ON_BALANCE", 121_310, "2027-04-01"),
        ("DAILY_SIMPLE_INTEREST", 121_599, "2027-04-01"),
        ("AMORTIZED", 115_673, "2027-04-01"),
    ] {
        let loan = json!({
            "id": "L362",
            "name": "L362",
            "startDate": "2026-01-01",
            "snapshotDate": "2026-05-28",
            "principalCents": 1_000_000,
            "annualRatePct": 12.0,
            "termMonths": 12,
            "billingModel": model,
            "convention": "THIRTY_360",
            "allocationStrategy": "FIFO",
            "roundingMode": "ROUND_HALF_UP",
            "deposits": [{"id": "P1", "effectiveDate": "2026-04-10", "amountCents": 100_000}],
            "changes": [{"id": "RA", "type": "RE_AGE", "effectiveDate": "2026-04-10", "moveMissedToEnd": true}]
        });
        let one = eval_cert(loan.clone(), &format!("#362 one {model}"));
        let ho = eval_cert(hand_over(&loan, &["2026-04-10"], "2026-05-28"), &format!("#362 ho {model}"));
        assert_eq!(one.summary.payoff_quote_cents, ho.summary.payoff_quote_cents, "{model} payoff");
        assert_eq!(one.bills.last().unwrap().total_due_cents, exp_last, "{model} one last");
        assert_eq!(ho.bills.last().unwrap().total_due_cents, exp_last, "{model} ho last");
        assert_eq!(ho.bills.last().unwrap().due_date, exp_last_due, "{model} due");
    }
}

#[test]
fn issue_363_future_rate_change_listed_bills_match_asked_with_late_fee_rule() {
    let loan = json!({
        "id": "L363",
        "name": "L363",
        "startDate": "2025-11-01",
        "snapshotDate": "2026-01-15",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": "DAILY_SIMPLE_INTEREST",
        "convention": "THIRTY_360",
        "allocationStrategy": "FIFO",
        "roundingMode": "ROUND_HALF_UP",
        "rateOverrides": [{"effectiveDate": "2026-02-11", "annualRatePct": 6.0, "plannedAtOrigination": true}],
        "lateFeeRule": {"graceDays": 10, "calculation": {"mode": "FLAT_CENTS", "flatCents": 1_500}, "applyToLoan": true},
        "deposits": []
    });
    let list_rep = eval_cert(loan.clone(), "#363 list");
    let due_now: i64 = list_rep
        .bills
        .iter()
        .filter(|b| b.due_date.as_str() <= "2026-01-15")
        .map(|b| b.remaining_due_cents)
        .sum();
    let mut paid = vec![json!({"id": "NOW", "effectiveDate": "2026-01-15", "amountCents": due_now})];
    let mut before_check = loan.clone();
    before_check["deposits"] = json!(paid.clone());
    let fees_before = eval_cert(before_check, "#363 before").fee_ledger.len();
    for b in &list_rep.bills {
        if b.due_date.as_str() > "2026-01-15" && b.remaining_due_cents > 0 {
            paid.push(json!({"id": b.due_date, "effectiveDate": b.due_date, "amountCents": b.remaining_due_cents}));
        }
    }
    let mut end_loan = loan;
    end_loan["snapshotDate"] = json!("2026-11-01");
    end_loan["deposits"] = json!(paid);
    let end_rep = eval_cert(end_loan, "#363 end");
    assert_eq!(end_rep.summary.payoff_quote_cents, 0);
    assert_eq!(end_rep.fee_ledger.len(), fees_before);

    // Exact hand-worked vector: $870.14 x 9 from May 2026.
    let v = json!({
        "id": "L363V",
        "name": "L363V",
        "startDate": "2026-01-01",
        "snapshotDate": "2026-03-15",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": "DAILY_SIMPLE_INTEREST",
        "convention": "THIRTY_360",
        "allocationStrategy": "FIFO",
        "roundingMode": "ROUND_HALF_UP",
        "rateOverrides": [{"effectiveDate": "2026-04-11", "annualRatePct": 6.0, "plannedAtOrigination": true}],
        "deposits": [{"id": "P", "effectiveDate": "2026-03-15", "amountCents": 177_698}]
    });
    let vr = eval_cert(v, "#363 vector");
    let may = vr.bills.iter().find(|b| b.due_date == "2026-05-01").unwrap();
    assert_eq!(may.total_due_cents, 87_014);
}

#[test]
fn issue_364_handoff_before_temporary_rate_ends_preserves_bills_all_models() {
    for model in ["AMORTIZED", "DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE"] {
        let base = json!({
            "id": "L364",
            "name": "L364",
            "startDate": "2026-01-01",
            "snapshotDate": "2026-07-05",
            "principalCents": 1_000_000,
            "annualRatePct": 12.0,
            "termMonths": 12,
            "billingModel": model,
            "convention": "THIRTY_360",
            "allocationStrategy": "FIFO",
            "roundingMode": "ROUND_HALF_UP",
            "changes": [{"id": "R", "type": "RATE", "effectiveDate": "2026-02-10", "until": "2026-07-01", "annualRatePct": 6.0, "payment": "RECALCULATE"}],
            "deposits": []
        });
        let mut paid = Vec::<Value>::new();
        for (day, more) in [
            ("2026-02-01", 0i64),
            ("2026-03-01", 0),
            ("2026-04-01", 0),
            ("2026-05-01", 0),
            ("2026-06-01", 0),
            ("2026-07-01", 100_000),
        ] {
            let mut tmp = base.clone();
            tmp["snapshotDate"] = json!(day);
            tmp["deposits"] = json!(paid.clone());
            let due: i64 = eval_cert(tmp, "#364 due")
                .bills
                .iter()
                .filter(|b| b.due_date.as_str() <= day)
                .map(|b| b.remaining_due_cents)
                .sum();
            paid.push(json!({"id": format!("P-{day}"), "effectiveDate": day, "amountCents": due + more}));
        }
        let mut loan = base;
        loan["deposits"] = json!(paid);
        let one = eval_cert(loan.clone(), &format!("#364 one {model}"));
        let ho = eval_cert(hand_over(&loan, &["2026-06-15"], "2026-07-05"), &format!("#364 ho {model}"));
        let after = |r: &twinpencils_core::servicing::ServicingEvaluationReport| -> Vec<(String, i64)> {
            r.bills
                .iter()
                .filter(|b| b.due_date.as_str() > "2026-07-01" && b.total_due_cents > 0)
                .map(|b| (b.due_date.clone(), b.remaining_due_cents))
                .collect()
        };
        assert_eq!(after(&ho), after(&one), "{model}");
        if model == "AMORTIZED" {
            let sep = after(&ho).into_iter().find(|(d, _)| d == "2026-09-01").unwrap().1;
            assert_eq!(sep, 72_806);
        }
    }
}

#[test]
fn issue_365_dsi_handoff_skip_waived_at_end_and_bounds() {
    let loan = json!({
        "id": "L365",
        "name": "L365",
        "startDate": "2026-01-01",
        "snapshotDate": "2026-04-20",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "contractPaymentCents": 88_849,
        "billingModel": "DAILY_SIMPLE_INTEREST",
        "convention": "THIRTY_360",
        "allocationStrategy": "FIFO",
        "roundingMode": "ROUND_HALF_UP",
        "deposits": [
            {"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_849},
            {"id": "P2", "effectiveDate": "2026-03-06", "amountCents": 88_849}
        ],
        "changes": [{"id": "S", "type": "SKIP", "effectiveDate": "2026-03-25", "dueDate": "2026-04-01", "interest": "WAIVED"}]
    });
    let one = eval_cert(loan.clone(), "#365 one");
    let ho1 = eval_cert(hand_over(&loan, &["2026-03-15"], "2026-04-20"), "#365 ho1");
    let ho2 = eval_cert(hand_over(&loan, &["2026-03-15", "2026-03-21"], "2026-04-20"), "#365 ho2");
    assert_eq!(one.summary.payoff_quote_cents, 846_844);
    assert_eq!(ho1.summary.payoff_quote_cents, 846_844);
    assert_eq!(ho2.summary.payoff_quote_cents, 846_844);

    // Fail-closed validation: negative or > MAX_MONETARY_CENTS rejected.
    let snap = eval_cert(
        json!({
            "id": "L365S",
            "name": "L365S",
            "startDate": "2026-01-01",
            "snapshotDate": "2026-03-15",
            "principalCents": 1_000_000,
            "annualRatePct": 12.0,
            "termMonths": 12,
            "contractPaymentCents": 88_849,
            "billingModel": "DAILY_SIMPLE_INTEREST",
            "convention": "THIRTY_360",
            "allocationStrategy": "FIFO",
            "roundingMode": "ROUND_HALF_UP",
            "deposits": [
                {"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_849},
                {"id": "P2", "effectiveDate": "2026-03-06", "amountCents": 88_849}
            ]
        }),
        "#365 snap",
    )
    .closing_snapshot;
    assert_eq!(snap.current_period_paid_interest_cents, Some(1_535));
    for bad in [-1i64, MAX_MONETARY_CENTS + 1] {
        let mut s = snap.clone();
        s.current_period_paid_interest_cents = Some(bad);
        let inp = parse_input(json!({
            "id": "L365B",
            "name": "L365B",
            "startDate": "2026-01-01",
            "snapshotDate": "2026-04-20",
            "principalCents": 1_000_000,
            "annualRatePct": 12.0,
            "termMonths": 12,
            "billingModel": "DAILY_SIMPLE_INTEREST",
            "convention": "THIRTY_360",
            "allocationStrategy": "FIFO",
            "roundingMode": "ROUND_HALF_UP",
            "opening": s,
            "deposits": []
        }));
        assert!(evaluate_servicing_loan(&inp).is_err(), "expected error for {bad}");
    }

    // Non-DSI ignores currentPeriodPaidInterestCents.
    let mut non_dsi_snap = snap;
    non_dsi_snap.current_period_paid_interest_cents = Some(1_535);
    let non_dsi = json!({
        "id": "L365ND",
        "name": "L365ND",
        "startDate": "2026-01-01",
        "snapshotDate": "2026-04-20",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": "AMORTIZED",
        "convention": "THIRTY_360",
        "allocationStrategy": "FIFO",
        "roundingMode": "ROUND_HALF_UP",
        "opening": non_dsi_snap,
        "deposits": [],
        "changes": [{"id": "S", "type": "SKIP", "effectiveDate": "2026-03-25", "dueDate": "2026-04-01", "interest": "WAIVED"}]
    });
    let mut plain_snap = non_dsi["opening"].clone();
    plain_snap.as_object_mut().unwrap().remove("currentPeriodPaidInterestCents");
    let mut plain = non_dsi.clone();
    plain["opening"] = plain_snap;
    assert_eq!(
        evaluate_servicing_loan(&parse_input(non_dsi)).unwrap().summary.payoff_quote_cents,
        evaluate_servicing_loan(&parse_input(plain)).unwrap().summary.payoff_quote_cents
    );
}

#[test]
fn issue_366_per_term_fee_paid_before_bill_opened_no_shortfall_or_late_fee() {
    for model in ["DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE", "AMORTIZED"] {
        for split in [false, true] {
            let mut deps = vec![
                json!({"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_849}),
                json!({"id": "P2", "effectiveDate": "2026-02-10", "amountCents": 2 * 88_849}),
            ];
            if split {
                deps.push(json!({"id": "P3A", "effectiveDate": "2026-05-01", "amountCents": 88_349}));
                deps.push(json!({"id": "P3B", "effectiveDate": "2026-05-01", "amountCents": 500}));
            } else {
                deps.push(json!({"id": "P3", "effectiveDate": "2026-05-01", "amountCents": 88_849}));
            }
            let loan = json!({
                "id": "L366",
                "name": "L366",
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
                "perTermFees": [{"period": 2, "feeCents": 500, "label": "Fee", "kind": "OTHER", "financeCharge": false}],
                "lateFeeRule": {"graceDays": 10, "calculation": {"mode": "FLAT_CENTS", "flatCents": 1_500}, "applyToLoan": true},
                "deposits": deps
            });
            let r = eval_cert(loan, &format!("#366 {model} split={split}"));
            assert_eq!(r.summary.total_past_due_cents, 0, "{model} split={split}");
            assert_eq!(r.late_fees.len(), 0, "{model} split={split}");
        }
    }
}

#[test]
fn issue_367_90_percent_rule_handoff_parity_and_bounds() {
    for model in ["DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE", "AMORTIZED"] {
        let loan = json!({
            "id": "L367",
            "name": "L367",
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
            "delinquencyThresholdPctBps": 9_000,
            "deposits": [
                {"id": "P1", "effectiveDate": "2026-02-02", "amountCents": 75_069},
                {"id": "P2", "effectiveDate": "2026-03-01", "amountCents": 60_000},
                {"id": "P3", "effectiveDate": "2026-04-03", "amountCents": 34_916},
                {"id": "P4", "effectiveDate": "2026-05-08", "amountCents": 80_000}
            ]
        });
        let one = eval_cert(loan.clone(), &format!("#367 one {model}"));
        let ho = eval_cert(hand_over(&loan, &["2026-04-15"], "2026-05-20"), &format!("#367 ho {model}"));
        assert_eq!(one.highlights.days_past_due, 49, "{model}");
        assert_eq!(one.summary.total_past_due_cents, 105_411, "{model}");
        assert_eq!(ho.highlights.days_past_due, 49, "{model}");
        assert_eq!(ho.summary.total_past_due_cents, 105_411, "{model}");
    }

    // Reverse direction (MOB): 9 days, $1,167.40.
    let rev = json!({
        "id": "L367R",
        "name": "L367R",
        "startDate": "2025-10-01",
        "snapshotDate": "2026-01-10",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 9,
        "billingModel": "MONTHLY_ON_BALANCE",
        "convention": "THIRTY_360",
        "allocationStrategy": "FIFO",
        "roundingMode": "ROUND_HALF_UP",
        "delinquencyThresholdPctBps": 9_000,
        "deposits": [
            {"id": "P1", "effectiveDate": "2025-11-05", "amountCents": 110_000},
            {"id": "P2", "effectiveDate": "2025-12-04", "amountCents": 40_000},
            {"id": "P3", "effectiveDate": "2026-01-06", "amountCents": 70_000}
        ]
    });
    let r_one = eval_cert(rev.clone(), "#367 rev one");
    let r_ho = eval_cert(hand_over(&rev, &["2025-12-14"], "2026-01-10"), "#367 rev ho");
    assert_eq!(r_one.highlights.days_past_due, 9);
    assert_eq!(r_one.summary.total_past_due_cents, 116_740);
    assert_eq!(r_ho.highlights.days_past_due, 9);
    assert_eq!(r_ho.summary.total_past_due_cents, 116_740);

    // Fail-closed validation: delinquencyRemainingCents > remainingCents rejected.
    let mut bad_snap = eval_cert(hand_over(&rev, &["2025-12-14"], "2025-12-14"), "#367 snap").closing_snapshot;
    let ub = bad_snap.unpaid_bills.first_mut().unwrap();
    ub.delinquency_remaining_cents = Some(ub.remaining_cents + 1);
    let bad_inp = parse_input(json!({
        "id": "L367B",
        "name": "L367B",
        "startDate": "2025-10-01",
        "snapshotDate": "2026-01-10",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 9,
        "billingModel": "MONTHLY_ON_BALANCE",
        "convention": "THIRTY_360",
        "allocationStrategy": "FIFO",
        "roundingMode": "ROUND_HALF_UP",
        "delinquencyThresholdPctBps": 9_000,
        "opening": bad_snap,
        "deposits": []
    }));
    assert!(evaluate_servicing_loan(&bad_inp).is_err());
}

#[test]
fn issue_369_small_balance_credit_post_writeoff_fee_and_tamper_killer() {
    for model in ["DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE", "AMORTIZED"] {
        let base_deps = json!([
            {"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_849},
            {"id": "P2", "effectiveDate": "2026-03-01", "amountCents": 88_849},
            {"id": "P3", "effectiveDate": "2026-04-01", "amountCents": 88_849},
            {"id": "P4", "effectiveDate": "2026-05-01", "amountCents": 88_849},
            {"id": "P5", "effectiveDate": "2026-06-01", "amountCents": 88_849},
            {"id": "P6", "effectiveDate": "2026-07-01", "amountCents": 88_849},
            {"id": "P7", "effectiveDate": "2026-08-01", "amountCents": 88_849},
            {"id": "P8", "effectiveDate": "2026-09-01", "amountCents": 88_849},
            {"id": "P9", "effectiveDate": "2026-10-01", "amountCents": 88_849},
            {"id": "P10", "effectiveDate": "2026-11-01", "amountCents": 88_849},
            {"id": "P11", "effectiveDate": "2026-12-01", "amountCents": 88_849}
        ]);
        let pre = json!({
            "id": "L369P",
            "name": "L369P",
            "startDate": "2026-01-01",
            "snapshotDate": "2027-01-01",
            "principalCents": 1_000_000,
            "annualRatePct": 12.0,
            "termMonths": 12,
            "billingModel": model,
            "convention": "THIRTY_360",
            "allocationStrategy": "FIFO",
            "roundingMode": "ROUND_HALF_UP",
            "deposits": base_deps
        });
        let last_due = eval_cert(pre.clone(), "#369 last due").summary.payoff_quote_cents;
        let mut deps = base_deps.as_array().unwrap().clone();
        deps.push(json!({"id": "P12", "effectiveDate": "2027-01-01", "amountCents": last_due - 700}));
        let sb_credit = json!({
            "id": "L369C",
            "name": "L369C",
            "startDate": "2026-01-01",
            "snapshotDate": "2027-01-10",
            "principalCents": 1_000_000,
            "annualRatePct": 12.0,
            "termMonths": 12,
            "billingModel": model,
            "convention": "THIRTY_360",
            "allocationStrategy": "FIFO",
            "roundingMode": "ROUND_HALF_UP",
            "smallBalanceCents": 499,
            "deposits": deps,
            "interestAdjustments": [{"id": "IC", "effectiveDate": "2027-01-10", "amountCents": -400}]
        });
        let r = eval_cert(sb_credit, &format!("#369 credit {model}"));
        assert_eq!(r.summary.written_off_small_balance_cents, 302, "{model}");

        // Post-writeoff fee certifies cleanly, and omitting it fails INV_PAYOFF_CONSERVATION.
        let mut fee_deps = base_deps.as_array().unwrap().clone();
        fee_deps.push(json!({"id": "P12", "effectiveDate": "2027-01-01", "amountCents": last_due - 300}));
        let sb_fee = json!({
            "id": "L369F",
            "name": "L369F",
            "startDate": "2026-01-01",
            "snapshotDate": "2027-01-10",
            "principalCents": 1_000_000,
            "annualRatePct": 12.0,
            "termMonths": 12,
            "billingModel": model,
            "convention": "THIRTY_360",
            "allocationStrategy": "FIFO",
            "roundingMode": "ROUND_HALF_UP",
            "smallBalanceCents": 499,
            "deposits": fee_deps,
            "fees": [{"id": "F1", "effectiveDate": "2027-01-10", "amountCents": 2_500, "kind": "OTHER"}]
        });
        let rf = eval_cert(sb_fee.clone(), &format!("#369 fee {model}"));
        assert_eq!(rf.summary.unpaid_fees_cents, 2_500, "{model}");
        let mut tampered = rf;
        tampered.summary.unpaid_fees_cents = 0;
        let bad_cert = verify_servicing_report_invariants(&parse_input(sb_fee), &tampered).unwrap();
        assert_eq!(bad_cert.status, "INVARIANT_FAILED", "{model} tamper-killer");
    }
}

#[test]
fn issue_370_month_end_totals_forgiveness_and_consecutive_modify_forgive() {
    for model in ["DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE", "AMORTIZED"] {
        let loan = parse_input(json!({
            "id": "L370",
            "name": "L370",
            "startDate": "2026-01-01",
            "snapshotDate": "2026-04-30",
            "principalCents": 1_000_000,
            "annualRatePct": 12.0,
            "termMonths": 12,
            "billingModel": model,
            "convention": "THIRTY_360",
            "allocationStrategy": "FIFO",
            "roundingMode": "ROUND_HALF_UP",
            "deposits": [
                {"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_849},
                {"id": "P2", "effectiveDate": "2026-03-01", "amountCents": 88_849},
                {"id": "P3", "effectiveDate": "2026-04-01", "amountCents": 88_849}
            ],
            "changes": [{"id": "F", "type": "FORGIVE", "effectiveDate": "2026-04-16", "forgiveRemaining": true}]
        }));
        let me = month_end_totals(&MonthEndTotalsInput {
            loan,
            from: "2026-04-01".into(),
            through: "2026-04-30".into(),
            entered_through: None,
        })
        .unwrap();
        assert_eq!(me.principal.activity.forgiven_cents, 761_080, "{model}");
        assert_eq!(me.principal.activity.charged_cents, 0, "{model}");
        assert_eq!(me.interest.activity.forgiven_cents, 3_805, "{model}");
        assert_eq!(me.interest.activity.charged_cents, 4_085, "{model}");
    }

    // 8 consecutive MODIFY(unpaidInterest: FORGIVE) runs cleanly in O(k) without recursion blow-up.
    let mut changes = Vec::new();
    for i in 1..=8 {
        changes.push(json!({
            "id": format!("M{i}"),
            "type": "MODIFY",
            "effectiveDate": format!("2026-0{i}-15"),
            "firstDueDate": format!("2026-0{}-01", i + 1),
            "payments": 12,
            "unpaidInterest": "FORGIVE",
            "pastDueBills": "CLEAR"
        }));
    }
    let multi = parse_input(json!({
        "id": "L370K",
        "name": "L370K",
        "startDate": "2026-01-01",
        "snapshotDate": "2026-08-31",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": "DAILY_SIMPLE_INTEREST",
        "convention": "THIRTY_360",
        "allocationStrategy": "FIFO",
        "roundingMode": "ROUND_HALF_UP",
        "deposits": [],
        "changes": changes
    }));
    let me_k = month_end_totals(&MonthEndTotalsInput {
        loan: multi,
        from: "2026-01-01".into(),
        through: "2026-08-31".into(),
        entered_through: None,
    })
    .unwrap();
    assert!(me_k.interest.activity.forgiven_cents > 0);
    assert!(me_k.interest.activity.charged_cents >= 0);
}

#[test]
fn issue_371_amortized_future_rate_leaves_todays_payoff_unchanged() {
    let loan = json!({
        "id": "L371",
        "name": "L371",
        "startDate": "2026-01-01",
        "snapshotDate": "2026-03-19",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": "AMORTIZED",
        "convention": "THIRTY_360",
        "allocationStrategy": "FIFO",
        "roundingMode": "ROUND_HALF_UP",
        "deposits": [
            {"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_849},
            {"id": "P2", "effectiveDate": "2026-03-01", "amountCents": 88_849},
            {"id": "EX", "effectiveDate": "2026-03-01", "amountCents": 300_000, "applyTo": ["PRINCIPAL"]}
        ],
        "changes": [{"id": "R", "type": "RATE", "effectiveDate": "2026-03-20", "annualRatePct": 6.0, "payment": "RECALCULATE"}]
    });
    let r = eval_cert(loan.clone(), "#371 payoff");
    assert_eq!(r.summary.payoff_quote_cents, 546_563);
    let mut paid = loan;
    paid["deposits"].as_array_mut().unwrap().push(json!({"id": "PO", "effectiveDate": "2026-03-19", "amountCents": 546_563}));
    let after = eval_cert(paid, "#371 paid");
    assert_eq!(after.summary.payoff_quote_cents, 0);
    assert!(after.highlights.is_paid_in_full);

    // asKnownOnDate causality: rate override entered after asKnownOnDate is excluded cleanly.
    let causal = json!({
        "id": "L371C",
        "name": "L371C",
        "startDate": "2026-01-01",
        "snapshotDate": "2026-03-19",
        "asKnownOnDate": "2026-03-19",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": "AMORTIZED",
        "convention": "THIRTY_360",
        "allocationStrategy": "FIFO",
        "roundingMode": "ROUND_HALF_UP",
        "rateOverrides": [{"effectiveDate": "2026-03-20", "enteredDate": "2026-03-25", "annualRatePct": 6.0, "plannedAtOrigination": true}],
        "deposits": [
            {"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_849},
            {"id": "P2", "effectiveDate": "2026-03-01", "amountCents": 88_849},
            {"id": "EX", "effectiveDate": "2026-03-01", "amountCents": 300_000, "applyTo": ["PRINCIPAL"]}
        ]
    });
    assert_eq!(eval_cert(causal, "#371 causal").summary.payoff_quote_cents, 546_563);
}

#[test]
fn issue_373_skip_and_due_date_on_bill_paid_before_handoff_and_semimonthly_1_31() {
    // DSI: April 1 paid ahead Mar 5, handed over Mar 10, SKIP(WAIVED) or DUE_DATE Mar 25 -> exact $7,650.94.
    let dsi_skip = json!({
        "id": "L373S", "name": "L373S", "startDate": "2026-01-01", "snapshotDate": "2026-04-20",
        "principalCents": 1_000_000, "annualRatePct": 12.0, "termMonths": 12,
        "billingModel": "DAILY_SIMPLE_INTEREST", "convention": "THIRTY_360",
        "allocationStrategy": "FIFO", "roundingMode": "ROUND_HALF_UP",
        "deposits": [
            {"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_849},
            {"id": "P2", "effectiveDate": "2026-03-01", "amountCents": 88_849},
            {"id": "P3", "effectiveDate": "2026-03-05", "amountCents": 88_849}
        ],
        "changes": [{"id": "C", "type": "SKIP", "effectiveDate": "2026-03-25", "dueDate": "2026-04-01", "interest": "WAIVED"}]
    });
    let r_skip = eval_cert(hand_over(&dsi_skip, &["2026-03-10"], "2026-04-20"), "#373 DSI SKIP");
    assert_eq!(r_skip.summary.payoff_quote_cents, 765_094);
    assert!(r_skip.warnings.iter().any(|w| w.code == "SKIP_ALREADY_PAID"));

    // MOB BY_DAYS: April 1 paid ahead Mar 20, handed over Mar 22, DUE_DATE Apr 1 -> Apr 15.
    let mob_move = json!({
        "id": "L373M", "name": "L373M", "startDate": "2026-01-01", "snapshotDate": "2026-05-20",
        "principalCents": 1_000_000, "annualRatePct": 12.0, "termMonths": 12,
        "billingModel": "MONTHLY_ON_BALANCE", "partialMonths": "BY_DAYS", "convention": "THIRTY_360",
        "allocationStrategy": "FIFO", "roundingMode": "ROUND_HALF_UP",
        "deposits": [
            {"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_849},
            {"id": "P2", "effectiveDate": "2026-03-01", "amountCents": 88_849},
            {"id": "P3", "effectiveDate": "2026-03-20", "amountCents": 88_849}
        ],
        "changes": [{"id": "C", "type": "DUE_DATE", "effectiveDate": "2026-03-25", "dueDate": "2026-04-01", "newDueDate": "2026-04-15"}]
    });
    assert_eq!(eval_cert(hand_over(&mob_move, &["2026-03-22"], "2026-04-10"), "#373 MOB Apr 10").summary.payoff_quote_cents, 763_363);
    assert_eq!(eval_cert(hand_over(&mob_move, &["2026-03-22"], "2026-05-20"), "#373 MOB May 20").summary.payoff_quote_cents, 773_511);

    // AMORTIZED: double hand-over preserves moved prepaid due date and interest.
    let amort_move = json!({
        "id": "L373A", "name": "L373A", "startDate": "2026-01-01", "snapshotDate": "2026-04-10",
        "principalCents": 1_000_000, "annualRatePct": 12.0, "termMonths": 12,
        "billingModel": "AMORTIZED", "convention": "THIRTY_360",
        "allocationStrategy": "FIFO", "roundingMode": "ROUND_HALF_UP",
        "deposits": [
            {"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_849},
            {"id": "P2", "effectiveDate": "2026-03-01", "amountCents": 88_849},
            {"id": "P3", "effectiveDate": "2026-03-05", "amountCents": 88_849}
        ],
        "changes": [{"id": "C", "type": "DUE_DATE", "effectiveDate": "2026-03-15", "dueDate": "2026-04-01", "newDueDate": "2026-04-15"}]
    });
    let ho_amort = eval_cert(hand_over(&amort_move, &["2026-03-10", "2026-03-20"], "2026-03-25"), "#373 AMORT 2x");
    assert_eq!(ho_amort.summary.payoff_quote_cents, 759_397);
    assert_eq!(eval_cert(hand_over(&amort_move, &["2026-03-10", "2026-03-20"], "2026-04-10"), "#373 AMORT Apr 10").summary.payoff_quote_cents, 763_605);

    // SemiMonthly [1, 31] hardening: backward walk across 30-day gap works cleanly.
    let sm = json!({
        "id": "L373SM", "name": "L373SM", "startDate": "2026-01-01", "snapshotDate": "2026-04-10",
        "principalCents": 1_000_000, "annualRatePct": 12.0, "termMonths": 12,
        "paymentFrequency": "SEMI_MONTHLY", "dueDays": [1, 31],
        "billingModel": "DAILY_SIMPLE_INTEREST", "convention": "ACTUAL_365",
        "allocationStrategy": "FIFO", "roundingMode": "ROUND_HALF_UP",
        "deposits": [
            {"id": "P1", "effectiveDate": "2026-01-31", "amountCents": 100_000},
            {"id": "P2", "effectiveDate": "2026-02-05", "amountCents": 100_000}
        ],
        "changes": [{"id": "C", "type": "DUE_DATE", "effectiveDate": "2026-02-20", "dueDate": "2026-02-28", "newDueDate": "2026-03-05"}]
    });
    let sm_one = eval_cert(sm.clone(), "#373 SM one");
    let sm_ho = eval_cert(hand_over(&sm, &["2026-02-10"], "2026-04-10"), "#373 SM ho");
    assert_eq!(sm_ho.summary.payoff_quote_cents, sm_one.summary.payoff_quote_cents);
}
