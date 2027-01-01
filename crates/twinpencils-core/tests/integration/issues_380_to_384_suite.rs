//! Regression, edge-case, negative-control, and tamper-killer suite for Phase A of v0.31.0:
//!   - #383: fee forgiveness in `monthEndTotals`, certifier, `waive_all_open_fees`, AMORTIZED `MODIFY(FORGIVE, KEEP)`
//!   - #384: MOB same-day payment on `MODIFY(unpaidInterest: FORGIVE, pastDueBills: KEEP)`
//!   - #381 Point 13: certifier past-due check excludes fees paid on bills due on/after snapshotDate
//!   - #381 Point 17: `highlights.paidOffDate` cleared across all models when closed loan owes a later fee
//!   - #381 Point 18: late-fee evaluator preserves `post_snapshot_dep_start` on MODIFY-day certifier replay
//!   - #381 Point 19: MOB `creditUnusedDaysOnPayoff` (`true` and `'SAME_DAY'`) lowers `totalForgivenCents` on `forgiveRemaining`

use serde_json::{json, Value};
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::servicing::{
    evaluate_servicing_loan, month_end_totals, MonthEndTotalsInput, ServicingLoanInput,
};

const MODELS: [&str; 3] = [
    "DAILY_SIMPLE_INTEREST",
    "MONTHLY_ON_BALANCE",
    "AMORTIZED",
];

fn parse_in(v: Value) -> ServicingLoanInput {
    serde_json::from_value(v).expect("valid ServicingLoanInput")
}

fn eval_rep(v: Value, label: &str) -> twinpencils_core::servicing::ServicingEvaluationReport {
    evaluate_servicing_loan(&parse_in(v)).unwrap_or_else(|e| panic!("{label} eval: {e}"))
}

fn eval_cert(v: Value, label: &str) -> twinpencils_core::servicing::ServicingEvaluationReport {
    let inp = parse_in(v);
    let rep = evaluate_servicing_loan(&inp).unwrap_or_else(|e| panic!("{label} eval: {e}"));
    let cert = certify_servicing_loan(&inp).unwrap_or_else(|e| panic!("{label} cert: {e}"));
    assert_eq!(cert.invariants.len(), 7, "{label}");
    assert_eq!(cert.engines.len(), 1, "{label}");
    assert_eq!(
        cert.status,
        "CERTIFIED",
        "{label}: {:?}",
        cert.invariants
            .iter()
            .filter(|i| !i.passed)
            .collect::<Vec<_>>()
    );
    rep
}

fn april_me(v: Value, from: &str, label: &str) -> twinpencils_core::servicing::MonthEndTotalsReport {
    month_end_totals(&MonthEndTotalsInput {
        loan: parse_in(v),
        from: from.to_string(),
        through: "2026-04-30".to_string(),
        entered_through: None,
    })
    .unwrap_or_else(|e| panic!("{label} monthEndTotals: {e}"))
}

fn base_383(model: &str) -> Value {
    json!({
        "id": "FEE",
        "name": "FEE",
        "startDate": "2026-01-01",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": model,
        "convention": "THIRTY_360",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "snapshotDate": "2026-04-30",
        "deposits": [
            {"id": "P0", "effectiveDate": "2026-02-01", "amountCents": 88_849},
            {"id": "P1", "effectiveDate": "2026-03-01", "amountCents": 88_849}
        ]
    })
}

#[test]
fn issue_383_fee_forgiveness_and_tamper_killer() {
    let late_fee = json!([{"id": "F", "effectiveDate": "2026-04-11", "amountCents": 1_500, "kind": "LATE"}]);
    let per_term_fees: Vec<Value> = (1..=12)
        .map(|p| json!({"period": p, "feeCents": 500, "label": "Service"}))
        .collect();

    for model in MODELS {
        let base = base_383(model);
        let plain_int = april_me(base.clone(), "2026-04-01", model).interest.activity;

        // Case 1: FORGIVE(feesCents: 1500) only — interest stays untouched, fees go to forgivenCents.
        let mut c1 = base.clone();
        c1["fees"] = late_fee.clone();
        c1["changes"] = json!([{"id": "C", "type": "FORGIVE", "effectiveDate": "2026-04-20", "feesCents": 1_500}]);
        let me1 = april_me(c1.clone(), "2026-04-01", model);
        assert_eq!(me1.interest.activity.charged_cents, plain_int.charged_cents, "{model}");
        assert_eq!(me1.interest.activity.forgiven_cents, 0, "{model}");
        assert_eq!(me1.fees.activity.charged_cents, 1_500, "{model}");
        assert_eq!(me1.fees.activity.forgiven_cents, 1_500, "{model}");
        assert_eq!(me1.fees.closing_cents, 0, "{model}");
        let me1_half = april_me(c1.clone(), "2026-04-16", model).fees;
        assert_eq!(me1_half.opening_cents, 1_500, "{model}");
        assert_eq!(me1_half.activity.charged_cents, 0, "{model}");
        assert_eq!(me1_half.activity.forgiven_cents, 1_500, "{model}");
        assert_eq!(me1_half.closing_cents, 0, "{model}");
        eval_cert(c1, model);

        // Case 2: forgiveRemaining: true while late fee is open — certified, fees in forgivenCents.
        let mut owed2_in = base.clone();
        owed2_in["fees"] = late_fee.clone();
        owed2_in["snapshotDate"] = json!("2026-04-20");
        let owed2 = eval_rep(owed2_in, model).summary.payoff_quote_cents;
        let mut c2 = base.clone();
        c2["fees"] = late_fee.clone();
        c2["changes"] = json!([{"id": "C", "type": "FORGIVE", "effectiveDate": "2026-04-20", "forgiveRemaining": true}]);
        let rep2 = eval_cert(c2.clone(), model);
        assert_eq!(rep2.summary.total_forgiven_cents, owed2, "{model}");
        let me2 = april_me(c2.clone(), "2026-04-01", model);
        assert_eq!(
            me2.principal.activity.forgiven_cents
                + me2.interest.activity.forgiven_cents
                + me2.fees.activity.forgiven_cents,
            owed2,
            "{model}"
        );
        assert_eq!(me2.fees.activity.forgiven_cents, 1_500, "{model}");
        assert_eq!(me2.fees.activity.waived_cents, 0, "{model}");

        // Tamper killer: changing total_forgiven_cents by 1500c must fail INV_CASH_CONSERVATION.
        let mut bad_rep = rep2.clone();
        bad_rep.summary.total_forgiven_cents -= 1_500;
        let tamper = verify_servicing_report_invariants(&parse_in(c2), &bad_rep)
            .expect("verify runs");
        assert_eq!(tamper.status, "INVARIANT_FAILED", "{model} tamper must fail");
        assert!(
            tamper
                .invariants
                .iter()
                .any(|i| !i.passed && i.id == "INV_CASH_CONSERVATION"),
            "{model} INV_CASH_CONSERVATION must fail"
        );

        // Case 3: forgiveRemaining: true with perTermFees — only due bills' fees are counted.
        let mut owed3_in = base.clone();
        owed3_in["perTermFees"] = json!(per_term_fees);
        owed3_in["snapshotDate"] = json!("2026-04-20");
        let owed3 = eval_rep(owed3_in, model).summary.payoff_quote_cents;
        let mut c3 = base.clone();
        c3["perTermFees"] = json!(per_term_fees);
        c3["changes"] = json!([{"id": "C", "type": "FORGIVE", "effectiveDate": "2026-04-20", "forgiveRemaining": true}]);
        let rep3 = eval_cert(c3.clone(), model);
        assert_eq!(rep3.summary.total_forgiven_cents, owed3, "{model}");
        let me3 = april_me(c3, "2026-04-01", model);
        assert_eq!(me3.fees.activity.charged_cents, 500, "{model}");
        assert_eq!(me3.fees.activity.forgiven_cents, 500, "{model}");

        // Case 4: Same-day FORGIVE(feesCents: 1500) + FORGIVE(forgiveRemaining: true) — no masking.
        let mut c4 = base.clone();
        c4["fees"] = late_fee.clone();
        c4["changes"] = json!([
            {"id": "C1", "type": "FORGIVE", "effectiveDate": "2026-04-20", "feesCents": 1_500},
            {"id": "C2", "type": "FORGIVE", "effectiveDate": "2026-04-20", "forgiveRemaining": true}
        ]);
        let rep4 = eval_cert(c4.clone(), model);
        assert_eq!(rep4.summary.total_forgiven_cents, owed2, "{model}");
        let me4 = april_me(c4, "2026-04-01", model);
        assert_eq!(me4.fees.activity.forgiven_cents, 1_500, "{model}");
        assert_eq!(me4.fees.activity.waived_cents, 0, "{model}");

        // Case 5: Fee waived with its own waivedDate stays under waivedCents.
        let mut c5 = base.clone();
        c5["fees"] = json!([{"id": "F", "effectiveDate": "2026-04-11", "amountCents": 1_500, "kind": "LATE", "waivedDate": "2026-04-15"}]);
        c5["changes"] = json!([{"id": "C", "type": "FORGIVE", "effectiveDate": "2026-04-20", "forgiveRemaining": true}]);
        eval_cert(c5.clone(), model);
        let me5 = april_me(c5, "2026-04-01", model).fees.activity;
        assert_eq!((me5.charged_cents, me5.forgiven_cents, me5.waived_cents), (1_500, 0, 1_500), "{model}");

        // Case 6: MODIFY(unpaidInterest: FORGIVE, pastDueBills: KEEP) measures actual forgiven interest.
        let mut c6_base = base.clone();
        c6_base["snapshotDate"] = json!("2026-04-20");
        let mut c6 = base.clone();
        c6["changes"] = json!([{
            "id": "C", "type": "MODIFY", "effectiveDate": "2026-04-20",
            "firstDueDate": "2026-05-01", "payments": 10,
            "unpaidInterest": "FORGIVE", "pastDueBills": "KEEP"
        }]);
        let mut c6_on_day = c6.clone();
        c6_on_day["snapshotDate"] = json!("2026-04-20");
        let expected_forg = if model == "AMORTIZED" { 4_820 } else { 13_745 };
        assert_eq!(
            eval_rep(c6_base, model).summary.payoff_quote_cents
                - eval_rep(c6_on_day, model).summary.payoff_quote_cents,
            expected_forg,
            "{model}"
        );
        let rep6 = eval_cert(c6.clone(), model);
        assert_eq!(rep6.summary.total_forgiven_cents, expected_forg, "{model}");
        assert_eq!(
            april_me(c6, "2026-04-01", model).interest.activity.forgiven_cents,
            expected_forg,
            "{model}"
        );
    }
}

#[test]
fn issue_384_mob_same_day_payment_with_modify_forgive_keep() {
    let make = |day: &str, amt: i64, pdb: &str, snap: &str| {
        json!({
            "id": "DAY",
            "name": "DAY",
            "startDate": "2026-01-01",
            "principalCents": 1_000_000,
            "annualRatePct": 12.0,
            "termMonths": 12,
            "billingModel": "MONTHLY_ON_BALANCE",
            "convention": "THIRTY_360",
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "snapshotDate": snap,
            "deposits": [
                {"id": "P0", "effectiveDate": "2026-02-01", "amountCents": 88_849},
                {"id": "P1", "effectiveDate": "2026-03-01", "amountCents": 88_849},
                {"id": "P2", "effectiveDate": day, "amountCents": amt}
            ],
            "changes": [{
                "id": "C",
                "type": "MODIFY",
                "effectiveDate": "2026-04-20",
                "firstDueDate": "2026-05-01",
                "payments": 10,
                "unpaidInterest": "FORGIVE",
                "pastDueBills": pdb
            }]
        })
    };
    let same_day = eval_cert(make("2026-04-20", 88_849, "KEEP", "2026-04-20"), "same_day");
    let day_before = eval_cert(make("2026-04-19", 88_849, "KEEP", "2026-04-20"), "day_before");
    let clear = eval_cert(make("2026-04-20", 88_849, "CLEAR", "2026-04-20"), "clear");
    assert_eq!(same_day.summary.payoff_quote_cents, 761_080);
    assert_eq!(same_day.summary.total_forgiven_cents, 4_820);
    assert_eq!(same_day.summary.payoff_quote_cents, day_before.summary.payoff_quote_cents);
    assert_eq!(same_day.summary.total_forgiven_cents, day_before.summary.total_forgiven_cents);
    assert_eq!(same_day.summary.payoff_quote_cents, clear.summary.payoff_quote_cents);
    assert_eq!(same_day.summary.total_forgiven_cents, clear.summary.total_forgiven_cents);

    for cents in [1, 1_000, 8_415, 40_000, 88_848, 88_849, 88_850, 100_000, 177_698, 300_000] {
        let with_mod = eval_cert(make("2026-04-20", cents, "KEEP", "2026-04-20"), "sweep");
        let mut without = make("2026-04-20", cents, "KEEP", "2026-04-20");
        without["changes"] = json!([]);
        let no_mod = eval_rep(without, "no_mod");
        assert!(
            with_mod.summary.payoff_quote_cents <= no_mod.summary.payoff_quote_cents,
            "cents={cents}: {} > {}",
            with_mod.summary.payoff_quote_cents,
            no_mod.summary.payoff_quote_cents
        );
    }

    let me = april_me(make("2026-04-20", 88_849, "KEEP", "2026-04-30"), "2026-04-01", "me");
    assert_eq!(me.interest.activity.forgiven_cents, 4_820);
    eval_cert(make("2026-04-20", 88_849, "KEEP", "2026-04-30"), "eom");
}

#[test]
fn issue_381_point_13_today_bill_fee_not_subtracted_from_past_due_cap() {
    let per_term_fees: Vec<Value> = (1..=12)
        .map(|p| json!({"period": p, "feeCents": 500, "label": "Fee"}))
        .collect();
    for model in ["DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE"] {
        for fcd in [false, true] {
            let loan = json!({
                "id": "P13",
                "name": "P13",
                "startDate": "2026-01-01",
                "principalCents": 1_000_000,
                "annualRatePct": 12.0,
                "termMonths": 12,
                "billingModel": model,
                "convention": "THIRTY_360",
                "roundingMode": "ROUND_HALF_UP",
                "allocationStrategy": "FIFO",
                "feesCountTowardDelinquency": fcd,
                "snapshotDate": "2026-05-01",
                "perTermFees": per_term_fees,
                "deposits": [
                    {"id": "P1", "effectiveDate": "2026-03-01", "amountCents": 89_349},
                    {"id": "P2", "effectiveDate": "2026-04-01", "amountCents": 89_349},
                    {"id": "P3", "effectiveDate": "2026-05-01", "amountCents": 40_000}
                ]
            });
            let rep = eval_cert(loan.clone(), &format!("{model} fcd={fcd}"));
            // Tamper check: inflating total_past_due_cents past the true cap must still fail.
            if !fcd {
                let mut bad = rep.clone();
                bad.summary.total_past_due_cents += 100;
                let tamper = verify_servicing_report_invariants(&parse_in(loan), &bad)
                    .expect("verify runs");
                assert_eq!(tamper.status, "INVARIANT_FAILED", "{model} tamper must fail");
                assert!(
                    tamper
                        .invariants
                        .iter()
                        .any(|i| !i.passed && i.id == "INV_BILL_CONSERVATION"),
                    "{model} INV_BILL_CONSERVATION must fail"
                );
            }
        }
    }
}

#[test]
fn issue_381_point_17_paid_off_date_cleared_when_closed_loan_gets_fee() {
    for model in MODELS {
        let mut deps = vec![
            json!({"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 340_022}),
            json!({"id": "P2", "effectiveDate": "2026-03-01", "amountCents": 340_022}),
            json!({"id": "P3", "effectiveDate": "2026-04-01", "amountCents": 340_023}),
        ];
        let open = json!({
            "id": "P17",
            "name": "P17",
            "startDate": "2026-01-01",
            "principalCents": 1_000_000,
            "annualRatePct": 12.0,
            "termMonths": 3,
            "billingModel": model,
            "convention": "THIRTY_360",
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "snapshotDate": "2026-04-15",
            "fees": [{"id": "F", "effectiveDate": "2026-04-10", "amountCents": 1_000}],
            "deposits": deps
        });
        let r_open = eval_cert(open, &format!("{model} open"));
        assert!(!r_open.highlights.is_paid_in_full, "{model}");
        assert_eq!(r_open.highlights.paid_off_date, None, "{model} open paidOffDate must be None");

        deps.push(json!({"id": "P4", "effectiveDate": "2026-04-20", "amountCents": 1_000}));
        let closed = json!({
            "id": "P17",
            "name": "P17",
            "startDate": "2026-01-01",
            "principalCents": 1_000_000,
            "annualRatePct": 12.0,
            "termMonths": 3,
            "billingModel": model,
            "convention": "THIRTY_360",
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "snapshotDate": "2026-04-25",
            "fees": [{"id": "F", "effectiveDate": "2026-04-10", "amountCents": 1_000}],
            "deposits": deps
        });
        let r_closed = eval_cert(closed, &format!("{model} closed"));
        assert!(r_closed.highlights.is_paid_in_full, "{model}");
        assert_eq!(r_closed.highlights.paid_off_date.as_deref(), Some("2026-04-20"), "{model}");
    }
}

#[test]
fn issue_381_point_18_late_fee_evaluator_forwards_post_snapshot_dep_start() {
    for model in MODELS {
        for snap in ["2026-04-20", "2026-04-21"] {
            let loan = json!({
                "id": "P18",
                "name": "P18",
                "startDate": "2026-01-01",
                "principalCents": 1_000_000,
                "annualRatePct": 12.0,
                "termMonths": 12,
                "billingModel": model,
                "convention": "THIRTY_360",
                "roundingMode": "ROUND_HALF_UP",
                "allocationStrategy": "FIFO",
                "snapshotDate": snap,
                "lateFeeRule": {
                    "graceDays": 10,
                    "calculation": {"mode": "FLAT_CENTS", "flatCents": 1_500},
                    "applyToLoan": true
                },
                "deposits": [
                    {"id": "P0", "effectiveDate": "2026-02-01", "amountCents": 88_849},
                    {"id": "P1", "effectiveDate": "2026-03-01", "amountCents": 88_849}
                ],
                "changes": [{
                    "id": "C",
                    "type": "MODIFY",
                    "effectiveDate": "2026-04-20",
                    "firstDueDate": "2026-05-01",
                    "payments": 10,
                    "unpaidInterest": "FORGIVE",
                    "pastDueBills": "KEEP"
                }]
            });
            eval_cert(loan, &format!("{model} {snap}"));
        }
    }
}

#[test]
fn issue_381_point_19_mob_unused_days_credit_on_forgive_remaining() {
    for mode in [json!(true), json!("SAME_DAY")] {
        let base = json!({
            "id": "P19",
            "name": "P19",
            "startDate": "2026-01-01",
            "principalCents": 1_000_000,
            "annualRatePct": 12.0,
            "termMonths": 12,
            "billingModel": "MONTHLY_ON_BALANCE",
            "convention": "THIRTY_360",
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "creditUnusedDaysOnPayoff": mode,
            "snapshotDate": "2026-04-20",
            "deposits": [
                {"id": "P0", "effectiveDate": "2026-02-01", "amountCents": 88_849},
                {"id": "P1", "effectiveDate": "2026-03-01", "amountCents": 88_849},
                {"id": "P2", "effectiveDate": "2026-04-01", "amountCents": 88_849},
                {"id": "P3", "effectiveDate": "2026-04-20", "amountCents": 88_849}
            ]
        });
        let owed = eval_rep(base.clone(), &format!("owed {mode}")).summary.payoff_quote_cents;
        assert_eq!(owed, 677_051, "{mode}");

        let mut forg = base;
        forg["changes"] = json!([{"id": "C", "type": "FORGIVE", "effectiveDate": "2026-04-20", "forgiveRemaining": true}]);
        let rep = eval_cert(forg.clone(), &format!("forg {mode}"));
        assert_eq!(rep.summary.total_forgiven_cents, owed, "{mode}");
        let me = april_me(forg, "2026-04-01", &format!("me {mode}"));
        assert_eq!(me.interest.activity.forgiven_cents, 0, "{mode}");
        assert_eq!(me.principal.activity.forgiven_cents, owed, "{mode}");
        assert_eq!(
            me.principal.activity.forgiven_cents
                + me.interest.activity.forgiven_cents
                + me.fees.activity.forgiven_cents,
            owed,
            "{mode}"
        );
    }
}

#[test]
fn issue_381_point_5_amortized_rate_change_on_exact_next_due_date() {
    for (label, extra, rate_date) in [
        ("nothing", json!({}), "2026-04-01"),
        ("fee_50", json!({"fees": [{"id": "F", "effectiveDate": "2026-03-10", "amountCents": 5_000}]}), "2026-04-01"),
        ("int_credit_100", json!({"interestAdjustments": [{"id": "I", "effectiveDate": "2026-03-10", "amountCents": -10_000}]}), "2026-04-01"),
        ("int_add_30", json!({"interestAdjustments": [{"id": "I", "effectiveDate": "2026-03-10", "amountCents": 3_000}]}), "2026-04-01"),
        ("mid_month_fee_50", json!({"fees": [{"id": "F", "effectiveDate": "2026-03-10", "amountCents": 5_000}]}), "2026-04-15"),
    ] {
        let mut loan = json!({
            "id": "P5",
            "name": "P5",
            "startDate": "2026-01-01",
            "principalCents": 1_000_000,
            "annualRatePct": 12.0,
            "termMonths": 12,
            "billingModel": "AMORTIZED",
            "convention": "THIRTY_360",
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "snapshotDate": "2026-03-12",
            "deposits": [
                {"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_849},
                {"id": "P2", "effectiveDate": "2026-03-01", "amountCents": 88_849}
            ],
            "changes": [{
                "id": "C",
                "type": "RATE",
                "effectiveDate": rate_date,
                "annualRatePct": 6.0,
                "payment": "RECALCULATE"
            }]
        });
        for (k, v) in extra.as_object().unwrap() {
            loan[k] = v.clone();
        }
        let r1 = eval_cert(loan.clone(), &format!("p5 mar12 {label}"));
        let apr_rem = r1
            .bills
            .iter()
            .find(|b| b.due_date == "2026-04-01")
            .unwrap()
            .remaining_due_cents;
        let may_listed = r1
            .bills
            .iter()
            .find(|b| b.due_date == "2026-05-01")
            .unwrap()
            .remaining_due_cents;
        loan["deposits"].as_array_mut().unwrap().push(json!({
            "id": "APR",
            "effectiveDate": "2026-04-01",
            "amountCents": apr_rem
        }));
        loan["snapshotDate"] = json!(if rate_date == "2026-04-15" { "2026-04-16" } else { "2026-04-15" });
        let r2 = eval_cert(loan, &format!("p5 apr15 {label}"));
        let may_asked = r2
            .bills
            .iter()
            .find(|b| b.due_date == "2026-05-01")
            .unwrap()
            .total_due_cents;
        assert_eq!(may_listed, may_asked, "point 5 {label}");
    }
}

#[test]
fn issue_381_point_7_projected_summary_when_last_bill_woken_up() {
    // 7a: 6-month DSI, last bill covered ahead with residual interest.
    let mut deps_a: Vec<Value> = ["02", "03", "04", "05", "06"]
        .iter()
        .enumerate()
        .map(|(i, m)| json!({"id": format!("P{}", i + 1), "effectiveDate": format!("2026-{m}-06"), "amountCents": 172_548}))
        .collect();
    deps_a.push(json!({"id": "P6", "effectiveDate": "2026-06-20", "amountCents": 172_600}));
    let loan_a = json!({
        "id": "P7A",
        "name": "P7A",
        "startDate": "2026-01-01",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 6,
        "billingModel": "DAILY_SIMPLE_INTEREST",
        "convention": "THIRTY_360",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "snapshotDate": "2026-06-20",
        "deposits": deps_a
    });
    let r_a = eval_cert(loan_a, "p7a");
    assert_eq!(r_a.bills.last().unwrap().remaining_due_cents, 785);
    assert_eq!(r_a.summary.projected_remaining_payments, 1);
    assert_eq!(r_a.summary.projected_final_payment_cents, Some(785));
    assert_eq!(r_a.summary.projected_payoff_date.as_deref(), Some("2026-07-01"));

    // 7b: DSI & MOB with contractPaymentCents: 100_000, Bill 11 missed, seen Dec 20.
    let deps_b: Vec<Value> = ["02", "03", "04", "05", "06", "07", "08", "09", "10", "11"]
        .iter()
        .enumerate()
        .map(|(i, m)| json!({"id": format!("P{}", i + 1), "effectiveDate": format!("2026-{m}-01"), "amountCents": 100_000}))
        .collect();
    for model in ["DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE"] {
        let loan_b = json!({
            "id": "P7B",
            "name": "P7B",
            "startDate": "2026-01-01",
            "principalCents": 1_000_000,
            "annualRatePct": 12.0,
            "termMonths": 12,
            "contractPaymentCents": 100_000,
            "billingModel": model,
            "convention": "THIRTY_360",
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "snapshotDate": "2026-12-20",
            "deposits": deps_b
        });
        let r_b = eval_cert(loan_b.clone(), &format!("p7b {model}"));
        assert_eq!(r_b.summary.projected_remaining_payments, 1, "{model}");
        assert_eq!(r_b.summary.projected_final_payment_cents, Some(59_569), "{model}");
        assert_eq!(r_b.summary.projected_payoff_date.as_deref(), Some("2027-01-01"), "{model}");

        // Post-maturity control: once past 2027-01-01, no future bill remains.
        let mut post = loan_b;
        post["snapshotDate"] = json!("2027-01-15");
        let r_post = eval_cert(post, &format!("p7b post {model}"));
        assert_eq!(r_post.summary.payoff_quote_cents, r_post.summary.total_past_due_cents, "{model}");
    }
}

#[test]
fn issue_381_point_11_same_day_split_payment_fee_gap_unwind() {
    for model in MODELS {
        for parts in [vec![50_000i64, 70_000], vec![50_000, 40_000], vec![2_000, 118_000]] {
            let total: i64 = parts.iter().sum();
            let make = |ps: &[i64]| {
                let mut deps = vec![
                    json!({"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_849}),
                    json!({"id": "P2", "effectiveDate": "2026-03-01", "amountCents": 88_849}),
                ];
                for (i, &amt) in ps.iter().enumerate() {
                    deps.push(json!({"id": format!("S{}", i + 1), "effectiveDate": "2026-04-01", "amountCents": amt}));
                }
                json!({
                    "id": "P11",
                    "name": "P11",
                    "startDate": "2026-01-01",
                    "principalCents": 1_000_000,
                    "annualRatePct": 12.0,
                    "termMonths": 12,
                    "billingModel": model,
                    "convention": "THIRTY_360",
                    "roundingMode": "ROUND_HALF_UP",
                    "allocationStrategy": "FIFO",
                    "snapshotDate": "2026-04-10",
                    "fees": [{"id": "F", "effectiveDate": "2026-03-10", "amountCents": 1_500}],
                    "deposits": deps
                })
            };
            let one = eval_cert(make(&[total]), &format!("p11 one {model} {total}"));
            let split = eval_cert(make(&parts), &format!("p11 split {model} {parts:?}"));
            let future_rems = |r: &twinpencils_core::servicing::ServicingEvaluationReport| -> Vec<i64> {
                r.bills
                    .iter()
                    .filter(|b| b.due_date.as_str() > "2026-04-10" && b.remaining_due_cents > 0)
                    .map(|b| b.remaining_due_cents)
                    .collect()
            };
            assert_eq!(future_rems(&split), future_rems(&one), "{model} {parts:?}");
            assert_eq!(split.summary.payoff_quote_cents, one.summary.payoff_quote_cents, "{model} {parts:?}");
        }
    }

    // AMORTIZED added-interest split in two on one day.
    let make_add = |ps: &[i64]| {
        let mut deps = vec![
            json!({"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_849}),
            json!({"id": "P2", "effectiveDate": "2026-03-01", "amountCents": 88_849}),
        ];
        for (i, &amt) in ps.iter().enumerate() {
            deps.push(json!({"id": format!("S{}", i + 1), "effectiveDate": "2026-04-01", "amountCents": amt}));
        }
        json!({
            "id": "P11A",
            "name": "P11A",
            "startDate": "2026-01-01",
            "principalCents": 1_000_000,
            "annualRatePct": 12.0,
            "termMonths": 12,
            "billingModel": "AMORTIZED",
            "convention": "THIRTY_360",
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "snapshotDate": "2026-04-10",
            "interestAdjustments": [{"id": "I", "effectiveDate": "2026-03-10", "amountCents": 1_500}],
            "deposits": deps
        })
    };
    let one = eval_cert(make_add(&[120_000]), "p11a one");
    let split = eval_cert(make_add(&[50_000, 70_000]), "p11a split");
    let fut = |r: &twinpencils_core::servicing::ServicingEvaluationReport| -> Vec<i64> {
        r.bills
            .iter()
            .filter(|b| b.due_date.as_str() > "2026-04-10" && b.remaining_due_cents > 0)
            .map(|b| b.remaining_due_cents)
            .collect()
    };
    assert_eq!(fut(&split), fut(&one));
}

#[test]
fn issue_381_point_14_mob_lifo_excess_over_last_bill_and_tamper_killer() {
    let loan = json!({
        "id": "P14",
        "name": "P14",
        "startDate": "2025-09-04",
        "principalCents": 1_760_000,
        "annualRatePct": 19.41,
        "termMonths": 3,
        "billingModel": "MONTHLY_ON_BALANCE",
        "convention": "ACTUAL_360",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "LIFO",
        "partialMonths": "BY_DAYS",
        "snapshotDate": "2025-12-20",
        "deposits": [
            {"id": "P1", "effectiveDate": "2025-10-04", "amountCents": 605_747},
            {"id": "P2", "effectiveDate": "2025-11-16", "amountCents": 605_747},
            {"id": "P3", "effectiveDate": "2025-12-04", "amountCents": 608_541},
            {"id": "P4", "effectiveDate": "2025-12-20", "amountCents": 1_892}
        ]
    });
    let rep = eval_cert(loan, "p14 mob lifo");
    assert_eq!(rep.summary.payoff_quote_cents, 0);

    // Tamper killer: genuine MOB single-deposit split mismatch (net_applied == total_paid) MUST fail.
    let clean_loan = json!({
        "id": "P14T",
        "name": "P14T",
        "startDate": "2026-01-01",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 3,
        "billingModel": "MONTHLY_ON_BALANCE",
        "convention": "THIRTY_360",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "snapshotDate": "2026-02-05",
        "deposits": [
            {"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 340_022}
        ]
    });
    let mut bad = eval_cert(clean_loan.clone(), "p14 tamper base");
    bad.deposit_traces[0].allocated_interest_cents += 100;
    bad.deposit_traces[0].allocated_principal_cents -= 100;
    let tamper = verify_servicing_report_invariants(&parse_in(clean_loan), &bad).expect("verify runs");
    assert_eq!(tamper.status, "INVARIANT_FAILED");
    assert!(tamper
        .invariants
        .iter()
        .any(|i| !i.passed && i.id == "INV_BILL_CONSERVATION"));
}

#[test]
fn issue_381_point_15_amortized_interest_added_after_forgive_or_small_balance() {
    for (label, extra) in [
        ("forgive_remaining", json!({"changes": [{"id": "F", "type": "FORGIVE", "effectiveDate": "2026-04-01", "forgiveRemaining": true}]})),
        ("small_balance", json!({"smallBalanceCents": 500})),
    ] {
        for model in MODELS {
            let mut loan = json!({
                "id": "P15",
                "name": "P15",
                "startDate": "2026-01-01",
                "principalCents": 1_000_000,
                "annualRatePct": 12.0,
                "termMonths": 3,
                "billingModel": model,
                "convention": "THIRTY_360",
                "roundingMode": "ROUND_HALF_UP",
                "allocationStrategy": "FIFO",
                "snapshotDate": "2026-05-01",
                "deposits": [
                    {"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 340_022},
                    {"id": "P2", "effectiveDate": "2026-03-01", "amountCents": 340_022},
                    {"id": "P3", "effectiveDate": "2026-04-01", "amountCents": 339_723}
                ],
                "interestAdjustments": [{"id": "I", "effectiveDate": "2026-04-10", "amountCents": 200}]
            });
            for (k, v) in extra.as_object().unwrap() {
                loan[k] = v.clone();
            }
            let r = eval_cert(loan, &format!("p15 {label} {model}"));
            assert_eq!(r.summary.payoff_quote_cents, 200, "{label} {model}");
            assert!(!r.highlights.is_paid_in_full, "{label} {model}");
        }
    }
}

#[test]
fn issue_381_point_16_amortized_per_term_fees_modify_keep() {
    let per_term_fees: Vec<Value> = (1..=12)
        .map(|p| json!({"period": p, "feeCents": 500, "label": "Fee"}))
        .collect();
    for (label, march_pay, fcd) in [
        ("partial_fcd_false", 60_000, false),
        ("unpaid_fcd_false", 0, false),
        ("partial_fcd_true", 60_000, true),
    ] {
        let mut deps = vec![json!({"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_849})];
        if march_pay > 0 {
            deps.push(json!({"id": "P2", "effectiveDate": "2026-03-01", "amountCents": march_pay}));
        }
        let loan = json!({
            "id": "P16",
            "name": "P16",
            "startDate": "2026-01-01",
            "principalCents": 1_000_000,
            "annualRatePct": 12.0,
            "termMonths": 12,
            "billingModel": "AMORTIZED",
            "convention": "THIRTY_360",
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "feesCountTowardDelinquency": fcd,
            "snapshotDate": "2026-04-24",
            "perTermFees": per_term_fees,
            "deposits": deps,
            "changes": [{
                "id": "C",
                "type": "MODIFY",
                "effectiveDate": "2026-03-20",
                "firstDueDate": "2026-04-01",
                "payments": 14
            }]
        });
        let r = eval_cert(loan, &format!("p16 {label}"));
        let last = r.bills.last().unwrap();
        let expected_int = (last.opening_balance_cents + 50) / 100;
        assert_eq!(last.scheduled_interest_cents, expected_int, "{label}");
    }
}

#[test]
fn issue_381_point_6_mob_due_date_by_days_modify_same_day_payment() {
    for (rate, amt) in [(12.0, 10_000), (12.0, 30_000), (6.0, 10_000), (6.0, 30_000)] {
        let mut reg_pmt_in = json!({
            "id": "P6_PMT",
            "name": "P6_PMT",
            "startDate": "2026-01-01",
            "principalCents": 1_000_000,
            "annualRatePct": rate,
            "termMonths": 12,
            "billingModel": "MONTHLY_ON_BALANCE",
            "convention": "THIRTY_360",
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "snapshotDate": "2026-01-01"
        });
        let reg_pmt = eval_rep(reg_pmt_in.clone(), "p6 reg pmt").summary.regular_payment_cents;
        reg_pmt_in["regularPaymentsCountFrom"] = json!("DUE_DATE");
        reg_pmt_in["partialMonths"] = json!("BY_DAYS");
        reg_pmt_in["snapshotDate"] = json!("2026-04-02");
        reg_pmt_in["deposits"] = json!([
            {"id": "P1", "effectiveDate": "2026-02-01", "amountCents": reg_pmt},
            {"id": "P2", "effectiveDate": "2026-03-01", "amountCents": reg_pmt},
            {"id": "P3", "effectiveDate": "2026-03-20", "amountCents": amt}
        ]);
        reg_pmt_in["changes"] = json!([{
            "id": "C",
            "type": "MODIFY",
            "effectiveDate": "2026-03-20",
            "firstDueDate": "2026-04-01",
            "payments": 10
        }]);
        let label = format!("p6 rate={rate} amt={amt}");
        let r = eval_cert(reg_pmt_in.clone(), &label);
        let mut replay = reg_pmt_in.clone();
        let mut last_due = "2026-04-02".to_string();
        for (i, b) in r.bills.iter().filter(|b| b.remaining_due_cents > 0).enumerate() {
            let eff = if b.due_date.as_str() > "2026-04-02" {
                b.due_date.clone()
            } else {
                "2026-04-02".to_string()
            };
            last_due = eff.clone();
            replay["deposits"].as_array_mut().unwrap().push(json!({
                "id": format!("B{i}"),
                "effectiveDate": eff,
                "amountCents": b.remaining_due_cents
            }));
        }
        replay["snapshotDate"] = json!(last_due);
        let r_end = eval_rep(replay, &format!("{label} replay"));
        assert_eq!(r_end.summary.payoff_quote_cents, 0, "{label}");
        assert_eq!(r_end.summary.unallocated_overpayment_cents, 0, "{label}");

        // Hand-over on 2026-03-25 matches single run on 2026-04-02.
        let mut pre_ho = reg_pmt_in.clone();
        pre_ho["snapshotDate"] = json!("2026-03-25");
        let snap = eval_cert(pre_ho, &format!("{label} pre_ho")).closing_snapshot;
        let mut ho = json!({
            "id": "P6_HO",
            "name": "P6_HO",
            "startDate": "2026-03-25",
            "principalCents": snap.principal_cents,
            "annualRatePct": rate,
            "termMonths": snap.payments_left,
            "billingModel": "MONTHLY_ON_BALANCE",
            "convention": "THIRTY_360",
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "regularPaymentsCountFrom": "DUE_DATE",
            "partialMonths": "BY_DAYS",
            "snapshotDate": "2026-04-02",
            "opening": snap,
            "deposits": []
        });
        let r_ho = eval_cert(ho.clone(), &format!("{label} ho"));
        ho["snapshotDate"] = json!("2026-04-02");
        assert_eq!(r_ho.summary.payoff_quote_cents, r.summary.payoff_quote_cents, "{label} ho payoff");
        assert_eq!(r_ho.summary.total_past_due_cents, r.summary.total_past_due_cents, "{label} ho past_due");
    }
}

#[test]
fn issue_381_point_9_mob_weekly_quote_minus_1c_early_window() {
    let base = json!({
        "id": "P9",
        "name": "P9",
        "startDate": "2025-06-01",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 52,
        "paymentFrequency": "WEEKLY",
        "billingModel": "MONTHLY_ON_BALANCE",
        "convention": "THIRTY_360",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "earlyPaymentWindowDays": 14,
        "snapshotDate": "2025-07-20",
        "deposits": []
    });
    let quote = eval_rep(base.clone(), "p9 base").summary.payoff_quote_cents;
    assert_eq!(quote, 1_016_156);

    let mut exact = base.clone();
    exact["deposits"] = json!([{"id": "Q", "effectiveDate": "2025-07-20", "amountCents": quote}]);
    let r_exact = eval_cert(exact, "p9 exact");
    assert_eq!(r_exact.summary.payoff_quote_cents, 0);

    let mut minus1 = base.clone();
    minus1["deposits"] = json!([{"id": "Q1", "effectiveDate": "2025-07-20", "amountCents": quote - 1}]);
    let r_m1 = eval_cert(minus1, "p9 minus1");
    assert_eq!(r_m1.summary.payoff_quote_cents, 1);

    // Normal early payment (catching up all 7 due bills plus Bill 8) still early-assesses Bill 8.
    let mut normal = base.clone();
    normal["deposits"] = json!([{"id": "E", "effectiveDate": "2025-07-20", "amountCents": 163_408}]);
    let r_norm = eval_cert(normal, "p9 normal");
    assert!(
        r_norm.accrual_lines.iter().any(|l| l.to_date == "2025-07-27"),
        "normal early payment must still early-assess Bill 8"
    );

    // Monotonic sweep around the threshold: paying more never raises payoff.
    let mut prev_payoff: Option<i64> = None;
    for amt in [quote - 5_000, quote - 2_000, quote - 500, quote - 10, quote - 1, quote] {
        let mut l = base.clone();
        l["deposits"] = json!([{"id": "S", "effectiveDate": "2025-07-20", "amountCents": amt}]);
        let r = eval_cert(l, &format!("p9 sweep {amt}"));
        if let Some(prev) = prev_payoff {
            assert!(
                r.summary.payoff_quote_cents <= prev,
                "amt={amt} raised payoff from {prev} to {}",
                r.summary.payoff_quote_cents
            );
        }
        prev_payoff = Some(r.summary.payoff_quote_cents);
    }
}

#[test]
fn issue_381_point_10_mob_whole_period_extra_by_days_moved_due_date() {
    let make = |new_due: &str, extra: Option<Value>, snap: &str| {
        let mut deps = vec![
            json!({"id": "P1", "effectiveDate": "2025-07-04", "amountCents": 75_927}),
            json!({"id": "P2", "effectiveDate": "2025-07-12", "amountCents": 75_927}),
            json!({"id": "P3", "effectiveDate": "2025-08-13", "amountCents": 75_927}),
        ];
        if let Some(e) = extra {
            deps.push(e);
        }
        deps.push(json!({"id": "P4", "effectiveDate": "2025-09-23", "amountCents": 75_927}));
        json!({
            "id": "P10",
            "name": "P10",
            "startDate": "2025-05-01",
            "principalCents": 1_000_000,
            "annualRatePct": 20.06,
            "termMonths": 15,
            "billingModel": "MONTHLY_ON_BALANCE",
            "convention": "THIRTY_360",
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "regularPaymentsCountFrom": "DUE_DATE",
            "partialMonths": {"periodLength": "WHOLE", "extraPrincipal": "BY_DAYS"},
            "earlyPaymentWindowDays": 0,
            "snapshotDate": snap,
            "changes": [{"id": "C", "type": "DUE_DATE", "effectiveDate": "2025-08-02", "dueDate": "2025-10-01", "newDueDate": new_due}],
            "deposits": deps
        })
    };

    let without = eval_cert(make("2025-10-13", None, "2025-10-24"), "p10 without");
    let with_1 = eval_cert(
        make("2025-10-13", Some(json!({"id": "X", "effectiveDate": "2025-09-21", "amountCents": 100})), "2025-10-24"),
        "p10 with $1",
    );
    assert!(
        with_1.summary.payoff_quote_cents <= without.summary.payoff_quote_cents,
        "payoff {} > {}",
        with_1.summary.payoff_quote_cents,
        without.summary.payoff_quote_cents
    );
    assert_eq!(without.summary.payoff_quote_cents, 774_064);

    // Shorter moved due date (Oct 1 -> Sep 20) + hand-over mid-period.
    let shorter_no = eval_cert(make("2025-09-20", None, "2025-10-24"), "p10 short without");
    let shorter_1 = eval_cert(
        make("2025-09-20", Some(json!({"id": "X", "effectiveDate": "2025-09-10", "amountCents": 100})), "2025-10-24"),
        "p10 short with $1",
    );
    assert!(
        shorter_1.summary.payoff_quote_cents <= shorter_no.summary.payoff_quote_cents,
        "shorter payoff {} > {}",
        shorter_1.summary.payoff_quote_cents,
        shorter_no.summary.payoff_quote_cents
    );
    let pre_ho = eval_cert(
        make("2025-10-13", Some(json!({"id": "X", "effectiveDate": "2025-09-21", "amountCents": 100})), "2025-09-25"),
        "p10 pre_ho",
    );
    let ho = json!({
        "id": "P10_HO",
        "name": "P10_HO",
        "startDate": "2025-09-25",
        "principalCents": pre_ho.closing_snapshot.principal_cents,
        "annualRatePct": 20.06,
        "termMonths": pre_ho.closing_snapshot.payments_left,
        "billingModel": "MONTHLY_ON_BALANCE",
        "convention": "THIRTY_360",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "regularPaymentsCountFrom": "DUE_DATE",
        "partialMonths": {"periodLength": "WHOLE", "extraPrincipal": "BY_DAYS"},
        "earlyPaymentWindowDays": 0,
        "snapshotDate": "2025-10-24",
        "opening": pre_ho.closing_snapshot,
        "deposits": []
    });
    let r_ho = eval_cert(ho, "p10 ho");
    assert_eq!(r_ho.summary.payoff_quote_cents, with_1.summary.payoff_quote_cents);
}

#[test]
fn issue_381_point_12_mob_weekly_split_same_day_payment() {
    let make = |parts: &[i64], with_fees: bool| {
        let mut loan = json!({
            "id": "P12",
            "name": "P12",
            "startDate": "2025-06-30",
            "principalCents": 1_920_000,
            "annualRatePct": 21.63,
            "termMonths": 26,
            "paymentFrequency": "WEEKLY",
            "contractPaymentCents": 39_671,
            "billingModel": "MONTHLY_ON_BALANCE",
            "convention": "THIRTY_360_US",
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "earlyPaymentWindowDays": 14,
            "snapshotDate": "2025-08-04",
            "deposits": parts.iter().enumerate().map(|(i, &a)| json!({
                "id": format!("S{}", i + 1),
                "effectiveDate": "2025-07-30",
                "amountCents": a
            })).collect::<Vec<_>>()
        });
        if with_fees {
            loan["perTermFees"] = json!((1..=26).map(|p| json!({"period": p, "feeCents": 500, "label": "Fee"})).collect::<Vec<_>>());
        }
        loan
    };
    let one = eval_cert(make(&[233_018], false), "p12 one");
    let split = eval_cert(make(&[167_618, 65_400], false), "p12 split");
    assert_eq!(one.summary.payoff_quote_cents, 1_733_710);
    assert_eq!(split.summary.payoff_quote_cents, one.summary.payoff_quote_cents);

    let one_f = eval_cert(make(&[233_018], true), "p12 one fees");
    let split_f = eval_cert(make(&[167_618, 65_400], true), "p12 split fees");
    assert_eq!(split_f.summary.payoff_quote_cents, one_f.summary.payoff_quote_cents);
}

#[test]
fn issue_381_i10_67_mob_due_date_same_day_late_fee_split_certifies() {
    let per_term_fees: Vec<Value> = (0..15)
        .filter(|k| k % 5 != 4)
        .map(|k| json!({"period": k + 1, "feeCents": 500, "label": "Fee"}))
        .collect();
    let make = |june18: Vec<Value>| {
        let mut deps = vec![
            json!({"id": "P0", "effectiveDate": "2026-02-03", "amountCents": 105_283}),
            json!({"id": "P1", "effectiveDate": "2026-03-19", "amountCents": 113_208}),
            json!({"id": "P2", "effectiveDate": "2026-04-01", "amountCents": 113_208}),
            json!({"id": "P3", "effectiveDate": "2026-05-03", "amountCents": 106_416}),
        ];
        deps.extend(june18);
        json!({
            "id": "I10_67",
            "name": "I10_67",
            "startDate": "2026-01-01",
            "principalCents": 1_600_000,
            "annualRatePct": 9.04,
            "termMonths": 15,
            "billingModel": "MONTHLY_ON_BALANCE",
            "convention": "ACTUAL_365",
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "regularPaymentsCountFrom": "DUE_DATE",
            "partialMonths": "BY_DAYS",
            "perTermFees": per_term_fees,
            "lateFeeRule": {
                "graceDays": 10,
                "calculation": {"mode": "FLAT_CENTS", "flatCents": 1_500},
                "applyToLoan": true
            },
            "changes": [{"id": "C", "type": "RE_AGE", "effectiveDate": "2026-04-15", "moveMissedToEnd": false}],
            "snapshotDate": "2026-07-04",
            "deposits": deps
        })
    };
    let split = eval_cert(
        make(vec![
            json!({"id": "P4", "effectiveDate": "2026-06-18", "amountCents": 113_208}),
            json!({"id": "P5", "effectiveDate": "2026-06-18", "amountCents": 16_981}),
        ]),
        "i10_67 split",
    );
    let combined = eval_cert(
        make(vec![json!({"id": "P45", "effectiveDate": "2026-06-18", "amountCents": 130_189})]),
        "i10_67 combined",
    );
    assert_eq!(split.summary.payoff_quote_cents, combined.summary.payoff_quote_cents);
    assert_eq!(split.summary.total_past_due_cents, combined.summary.total_past_due_cents);
}

#[test]
fn issue_381_point_11_forward_refund_same_day_fee_and_added_int_reverts_cleanly() {
    for model in MODELS {
        for (label, extra) in [
            (
                "late_fee",
                json!({"fees": [{"id": "F", "effectiveDate": "2026-03-10", "amountCents": 1_500, "kind": "LATE"}]}),
            ),
            (
                "added_int",
                json!({"interestAdjustments": [{"id": "I", "effectiveDate": "2026-03-10", "amountCents": 9_800}]}),
            ),
        ] {
            let make = |deps: Vec<Value>| {
                let mut l = json!({
                    "id": "P11_RF",
                    "name": "P11_RF",
                    "startDate": "2026-01-01",
                    "principalCents": 1_000_000,
                    "annualRatePct": 12.0,
                    "termMonths": 12,
                    "billingModel": model,
                    "convention": "THIRTY_360",
                    "roundingMode": "ROUND_HALF_UP",
                    "allocationStrategy": "FIFO",
                    "snapshotDate": "2026-04-20",
                    "deposits": deps
                });
                for (k, v) in extra.as_object().unwrap() {
                    l[k] = v.clone();
                }
                l
            };
            // Refund P2 in full -> matches P1 alone (DSI legitimately saves 9 days of interest on P2 while held).
            let p1_only = eval_cert(
                make(vec![json!({"id": "P1", "effectiveDate": "2026-04-01", "amountCents": 100_000})]),
                &format!("p11rf p1_only {label} {model}"),
            );
            let p2_refunded = eval_cert(
                make(vec![
                    json!({"id": "P1", "effectiveDate": "2026-04-01", "amountCents": 100_000}),
                    json!({
                        "id": "P2",
                        "effectiveDate": "2026-04-01",
                        "amountCents": 80_000,
                        "refunds": [{"id": "R2", "effectiveDate": "2026-04-10", "amountCents": 80_000}]
                    }),
                ]),
                &format!("p11rf p2_refunded {label} {model}"),
            );
            let b_p1: Vec<_> = p1_only.bills.iter().map(|b| b.remaining_due_cents).collect();
            let b_r2: Vec<_> = p2_refunded.bills.iter().map(|b| b.remaining_due_cents).collect();
            assert_eq!(&b_r2[..b_r2.len() - 1], &b_p1[..b_p1.len() - 1], "p2 refunded bills {label} {model}");
            assert!(
                p2_refunded.summary.payoff_quote_cents <= p1_only.summary.payoff_quote_cents + 2,
                "p2 refunded payoff {label} {model}: {} vs {}",
                p2_refunded.summary.payoff_quote_cents,
                p1_only.summary.payoff_quote_cents
            );
            assert_eq!(
                p2_refunded.summary.total_past_due_cents,
                p1_only.summary.total_past_due_cents,
                "p2 refunded past_due {label} {model}"
            );

            // Refund P1 in full -> matches P2 alone.
            let p2_only = eval_cert(
                make(vec![json!({"id": "P2", "effectiveDate": "2026-04-01", "amountCents": 80_000})]),
                &format!("p11rf p2_only {label} {model}"),
            );
            let p1_refunded = eval_cert(
                make(vec![
                    json!({
                        "id": "P1",
                        "effectiveDate": "2026-04-01",
                        "amountCents": 100_000,
                        "refunds": [{"id": "R1", "effectiveDate": "2026-04-10", "amountCents": 100_000}]
                    }),
                    json!({"id": "P2", "effectiveDate": "2026-04-01", "amountCents": 80_000}),
                ]),
                &format!("p11rf p1_refunded {label} {model}"),
            );
            let b_p2: Vec<_> = p2_only.bills.iter().map(|b| b.remaining_due_cents).collect();
            let b_r1: Vec<_> = p1_refunded.bills.iter().map(|b| b.remaining_due_cents).collect();
            assert_eq!(
                b_r1[..b_r1.len() - 1].iter().sum::<i64>(),
                b_p2[..b_p2.len() - 1].iter().sum::<i64>(),
                "p1 refunded total bills {label} {model}: {b_r1:?} vs {b_p2:?}"
            );
            assert!(
                p1_refunded.summary.payoff_quote_cents <= p2_only.summary.payoff_quote_cents + 2,
                "p1 refunded payoff {label} {model}: {} vs {}",
                p1_refunded.summary.payoff_quote_cents,
                p2_only.summary.payoff_quote_cents
            );
            assert_eq!(
                p1_refunded.summary.total_past_due_cents,
                p2_only.summary.total_past_due_cents,
                "p1 refunded past_due {label} {model}"
            );
        }
    }
}

fn hand_over_json(loan: &Value, day: &str, through: &str) -> Value {
    let mut pre = loan.clone();
    pre["snapshotDate"] = json!(day);
    for key in ["deposits", "changes", "fees", "interestAdjustments"] {
        if let Some(arr) = loan.get(key).and_then(Value::as_array) {
            let kept: Vec<Value> = arr
                .iter()
                .filter(|x| x.get("effectiveDate").and_then(Value::as_str).is_some_and(|d| d <= day))
                .cloned()
                .collect();
            pre[key] = Value::Array(kept);
        }
    }
    let snap = eval_cert(pre, &format!("hand_over pre {day}")).closing_snapshot;
    let mut post = loan.clone();
    post["startDate"] = json!(day);
    post["snapshotDate"] = json!(through);
    post["principalCents"] = json!(snap.principal_cents);
    post["termMonths"] = json!(snap.payments_left);
    if let Some(rp) = snap.regular_payment_cents {
        post["contractPaymentCents"] = json!(rp);
    } else if let Some(obj) = post.as_object_mut() {
        obj.remove("contractPaymentCents");
    }
    if let Some(pf) = snap.payment_frequency {
        post["paymentFrequency"] = serde_json::to_value(pf).unwrap();
    }
    if let Some(obj) = post.as_object_mut() {
        obj.remove("interestOnlyPeriods");
    }
    post["opening"] = serde_json::to_value(&snap).unwrap();
    for key in ["deposits", "changes", "fees", "interestAdjustments"] {
        if let Some(arr) = loan.get(key).and_then(Value::as_array) {
            let kept: Vec<Value> = arr
                .iter()
                .filter(|x| x.get("effectiveDate").and_then(Value::as_str).is_some_and(|d| d > day))
                .cloned()
                .collect();
            post[key] = Value::Array(kept);
        }
    }
    post
}

#[test]
fn issue_381_point_1_temp_rate_ends_partially_paid_next_bill_handoff() {
    for model in MODELS {
        let loan = json!({
            "id": "P1",
            "name": "P1",
            "startDate": "2026-01-01",
            "principalCents": 1_000_000,
            "annualRatePct": 12.0,
            "termMonths": 12,
            "billingModel": model,
            "convention": "THIRTY_360",
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "snapshotDate": "2026-08-10",
            "deposits": [
                {"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_849},
                {"id": "P2", "effectiveDate": "2026-03-01", "amountCents": 88_849},
                {"id": "P3", "effectiveDate": "2026-04-01", "amountCents": 88_849},
                {"id": "P4", "effectiveDate": "2026-05-01", "amountCents": 88_849},
                {"id": "P5", "effectiveDate": "2026-06-01", "amountCents": 88_849},
                {"id": "P6", "effectiveDate": "2026-07-01", "amountCents": 88_849}
            ],
            "changes": [{
                "id": "R",
                "type": "RATE",
                "effectiveDate": "2026-02-10",
                "annualRatePct": 6.0,
                "until": "2026-07-01",
                "payment": "RECALCULATE"
            }]
        });
        let one = eval_cert(loan.clone(), &format!("p1 one {model}"));
        let once_in = hand_over_json(&loan, "2026-07-15", "2026-08-10");
        let once = eval_cert(once_in.clone(), &format!("p1 once {model}"));
        let twice_in = hand_over_json(&once_in, "2026-07-20", "2026-08-10");
        let twice = eval_cert(twice_in, &format!("p1 twice {model}"));
        let aug_one = one.bills.iter().find(|b| b.due_date == "2026-08-01").unwrap().total_due_cents;
        for (tag, got) in [("once", &once), ("twice", &twice)] {
            let aug_got = got.bills.iter().find(|b| b.due_date == "2026-08-01").unwrap().total_due_cents;
            assert_eq!(aug_got, aug_one, "p1 {model} {tag} aug bill");
            assert_eq!(got.bills.last().unwrap().total_due_cents, one.bills.last().unwrap().total_due_cents, "p1 {model} {tag} last bill");
            assert_eq!(got.summary.payoff_quote_cents, one.summary.payoff_quote_cents, "p1 {model} {tag} payoff");
        }
    }
}

#[test]
fn issue_381_point_2_ninety_percent_rule_paid_ahead_handoff() {
    for model in MODELS {
        let base = json!({
            "id": "P2",
            "name": "P2",
            "startDate": "2026-01-01",
            "principalCents": 1_000_000,
            "annualRatePct": 12.0,
            "termMonths": 12,
            "billingModel": model,
            "convention": "THIRTY_360",
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "delinquencyThresholdPctBps": 9000,
            "deposits": [
                {"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 80_000},
                {"id": "P2", "effectiveDate": "2026-03-01", "amountCents": 97_698},
                {"id": "P3", "effectiveDate": "2026-04-08", "amountCents": 72_000}
            ]
        });
        for day in ["2026-04-20", "2026-05-03"] {
            let mut loan = base.clone();
            loan["snapshotDate"] = json!(day);
            let one = eval_cert(loan.clone(), &format!("p2 one {model} {day}"));
            let once_in = hand_over_json(&loan, "2026-03-15", day);
            let once = eval_cert(once_in.clone(), &format!("p2 once {model} {day}"));
            let twice_in = hand_over_json(&once_in, "2026-03-25", day);
            let twice = eval_cert(twice_in, &format!("p2 twice {model} {day}"));
            for (tag, got) in [("once", &once), ("twice", &twice)] {
                assert_eq!(got.summary.total_past_due_cents, one.summary.total_past_due_cents, "p2 {model} {day} {tag} past_due");
                assert_eq!(got.highlights.days_past_due, one.highlights.days_past_due, "p2 {model} {day} {tag} dpd");
            }
        }
    }
}

#[test]
fn issue_381_point_3_mob_moved_due_date_paid_ahead_handoff() {
    // Fully paid ahead.
    let full = json!({
        "id": "P3F",
        "name": "P3F",
        "startDate": "2026-01-01",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": "MONTHLY_ON_BALANCE",
        "convention": "THIRTY_360",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "deposits": [
            {"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_849},
            {"id": "P2", "effectiveDate": "2026-03-01", "amountCents": 88_849},
            {"id": "P3", "effectiveDate": "2026-04-01", "amountCents": 88_849},
            {"id": "P4", "effectiveDate": "2026-04-25", "amountCents": 88_849}
        ],
        "changes": [{"id": "D", "type": "DUE_DATE", "effectiveDate": "2026-04-26", "dueDate": "2026-05-01", "newDueDate": "2026-05-12"}]
    });
    for day in ["2026-05-20", "2026-06-13"] {
        let mut loan = full.clone();
        loan["snapshotDate"] = json!(day);
        let one = eval_cert(loan.clone(), &format!("p3 full one {day}"));
        let ho = eval_cert(hand_over_json(&loan, "2026-04-28", day), &format!("p3 full ho {day}"));
        assert_eq!(ho.summary.payoff_quote_cents, one.summary.payoff_quote_cents, "p3 full {day}");
    }

    // Partially paid ahead (early-assessed before move).
    let mut part = full.clone();
    part["deposits"][3]["amountCents"] = json!(40_000);
    for day in ["2026-05-20", "2026-06-13"] {
        let mut loan = part.clone();
        loan["snapshotDate"] = json!(day);
        let one = eval_cert(loan.clone(), &format!("p3 part one {day}"));
        let ho = eval_cert(hand_over_json(&loan, "2026-04-28", day), &format!("p3 part ho {day}"));
        assert_eq!(ho.summary.payoff_quote_cents, one.summary.payoff_quote_cents, "p3 part {day}");
    }
}

#[test]
fn issue_381_point_4_amortized_prepaid_io_periods_handoff_and_refund() {
    let loan = json!({
        "id": "P4",
        "name": "P4",
        "startDate": "2025-05-01",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": "AMORTIZED",
        "interestOnlyPeriods": 3,
        "convention": "THIRTY_360",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "snapshotDate": "2025-07-02",
        "deposits": [
            {"id": "P1", "effectiveDate": "2025-06-01", "amountCents": 100_000},
            {"id": "P2", "effectiveDate": "2025-06-22", "amountCents": 180_000}
        ]
    });
    for day in ["2025-06-25", "2025-07-02"] {
        let mut l = loan.clone();
        l["snapshotDate"] = json!(day);
        let one = eval_cert(l.clone(), &format!("p4 one {day}"));
        let once_in = hand_over_json(&l, "2025-06-04", day);
        let once = eval_cert(once_in.clone(), &format!("p4 once {day}"));
        assert_eq!(once.summary.payoff_quote_cents, one.summary.payoff_quote_cents, "p4 once payoff {day}");
        if day == "2025-07-02" {
            assert_eq!(once.summary.payoff_quote_cents, 739_169);
            let next_one = one.bills.iter().find(|b| b.remaining_due_cents > 0).unwrap().remaining_due_cents;
            let next_once = once.bills.iter().find(|b| b.remaining_due_cents > 0).unwrap().remaining_due_cents;
            assert_eq!(next_once, next_one);
            assert_eq!(next_once, 96_898);
            let twice = eval_cert(hand_over_json(&once_in, "2025-06-25", day), "p4 twice");
            assert_eq!(twice.summary.payoff_quote_cents, one.summary.payoff_quote_cents);
        }
    }
    // Refund of P2 after hand-over reverts back cleanly.
    let mut refunded = loan.clone();
    refunded["snapshotDate"] = json!("2025-07-02");
    refunded["deposits"][1]["refunds"] = json!([{"id": "R2", "effectiveDate": "2025-06-28", "amountCents": 180_000}]);
    let one_rf = eval_cert(refunded.clone(), "p4 one rf");
    let ho_rf = eval_cert(hand_over_json(&refunded, "2025-06-04", "2025-07-02"), "p4 ho rf");
    assert_eq!(ho_rf.summary.payoff_quote_cents, one_rf.summary.payoff_quote_cents);
}

#[test]
fn issue_381_i8_regressions_340_and_43() {
    // I8 #340: MOB DUE_DATE WHOLE partially paid ahead on hand-over, due date moved after hand-over.
    let loan_340 = json!({
        "id": "I8_340",
        "name": "I8_340",
        "startDate": "2026-01-01",
        "principalCents": 1_600_000,
        "annualRatePct": 16.63,
        "termMonths": 12,
        "billingModel": "MONTHLY_ON_BALANCE",
        "regularPaymentsCountFrom": "DUE_DATE",
        "partialMonths": "WHOLE",
        "convention": "THIRTY_360",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "snapshotDate": "2026-07-13",
        "changes": [{
            "id": "C",
            "type": "DUE_DATE",
            "effectiveDate": "2026-04-26",
            "dueDate": "2026-05-01",
            "newDueDate": "2026-05-07"
        }],
        "deposits": [
            {"id": "P0", "effectiveDate": "2026-02-01", "amountCents": 145_647},
            {"id": "P1", "effectiveDate": "2026-03-01", "amountCents": 145_647},
            {"id": "P2", "effectiveDate": "2026-04-01", "amountCents": 145_647},
            {"id": "AHEAD", "effectiveDate": "2026-04-24", "amountCents": 88_100},
            {"id": "P3", "effectiveDate": "2026-05-01", "amountCents": 145_647},
            {"id": "P4", "effectiveDate": "2026-06-01", "amountCents": 145_647},
            {"id": "P5", "effectiveDate": "2026-07-01", "amountCents": 145_647}
        ]
    });
    let r340_one = eval_cert(loan_340.clone(), "i8_340 one");
    let r340_h1_in = hand_over_json(&loan_340, "2026-04-24", "2026-07-13");
    let r340_h1 = eval_cert(r340_h1_in.clone(), "i8_340 h1");
    let r340_h2 = eval_cert(hand_over_json(&r340_h1_in, "2026-05-18", "2026-07-13"), "i8_340 h2");
    for (tag, got) in [("once", &r340_h1), ("twice", &r340_h2)] {
        assert_eq!(got.summary.payoff_quote_cents, r340_one.summary.payoff_quote_cents, "i8_340 {tag} payoff");
        assert_eq!(got.bills.last().unwrap().total_due_cents, r340_one.bills.last().unwrap().total_due_cents, "i8_340 {tag} last");
    }

    // I8 #43: Multiple consecutive paid-ahead bills keeping prior payment across double hand-over.
    let loan_43 = json!({
        "id": "I8_43",
        "name": "I8_43",
        "startDate": "2026-01-01",
        "principalCents": 300_000,
        "annualRatePct": 13.17,
        "termMonths": 15,
        "billingModel": "MONTHLY_ON_BALANCE",
        "regularPaymentsCountFrom": "RECEIVED",
        "partialMonths": "BY_DAYS",
        "convention": "THIRTY_360",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "snapshotDate": "2026-10-08",
        "changes": [{
            "id": "C",
            "type": "RATE",
            "effectiveDate": "2026-04-13",
            "annualRatePct": 6.0,
            "until": "2026-07-01",
            "payment": "RECALCULATE"
        }],
        "deposits": [
            {"id": "P0", "effectiveDate": "2026-02-01", "amountCents": 21_801},
            {"id": "P1", "effectiveDate": "2026-03-01", "amountCents": 21_801},
            {"id": "P2", "effectiveDate": "2026-04-01", "amountCents": 21_801},
            {"id": "P3", "effectiveDate": "2026-05-01", "amountCents": 21_801},
            {"id": "P4", "effectiveDate": "2026-06-01", "amountCents": 21_801},
            {"id": "AHEAD", "effectiveDate": "2026-06-18", "amountCents": 94_800},
            {"id": "P5", "effectiveDate": "2026-07-01", "amountCents": 21_801},
            {"id": "P6", "effectiveDate": "2026-08-01", "amountCents": 21_801},
            {"id": "P7", "effectiveDate": "2026-09-01", "amountCents": 21_801},
            {"id": "P8", "effectiveDate": "2026-10-01", "amountCents": 21_801}
        ]
    });
    let r43_one = eval_cert(loan_43.clone(), "i8_43 one");
    let r43_h1_in = hand_over_json(&loan_43, "2026-06-22", "2026-10-08");
    let r43_h1 = eval_cert(r43_h1_in.clone(), "i8_43 h1");
    let r43_h2 = eval_cert(hand_over_json(&r43_h1_in, "2026-08-09", "2026-10-08"), "i8_43 h2");
    for (tag, got) in [("once", &r43_h1), ("twice", &r43_h2)] {
        let next_one = r43_one.bills.iter().find(|b| b.due_date.as_str() > "2026-10-08" && b.remaining_due_cents > 0).unwrap().remaining_due_cents;
        let next_got = got.bills.iter().find(|b| b.due_date.as_str() > "2026-10-08" && b.remaining_due_cents > 0).unwrap().remaining_due_cents;
        assert!((next_got - next_one).abs() <= 2, "i8_43 {tag} next: {next_got} vs {next_one}");
        assert!((got.bills.last().unwrap().remaining_due_cents - r43_one.bills.last().unwrap().remaining_due_cents).abs() <= 2, "i8_43 {tag} last");
        assert!((got.summary.payoff_quote_cents - r43_one.summary.payoff_quote_cents).abs() <= 2, "i8_43 {tag} payoff");
    }
}

#[test]
fn f3_622_per_term_fee_above_bill_due_refund_and_repay_certifies() {
    let loan = json!({
        "id": "F3-622",
        "name": "PropLoan",
        "startDate": "2025-10-01",
        "snapshotDate": "2026-05-06",
        "principalCents": 27_674,
        "annualRateBps": 1_326,
        "termMonths": 27,
        "billingModel": "AMORTIZED",
        "allocationStrategy": "CUSTOM_ORDER",
        "customWaterfall": ["FEES", "PRINCIPAL", "INTEREST"],
        "convention": "ACTUAL_ACTUAL",
        "roundingMode": "ROUND_HALF_DOWN",
        "paymentFrequency": "BI_WEEKLY",
        "convertExcessToPrincipal": false,
        "originationFeeCents": 1_293,
        "interestOnlyPeriods": 0,
        "skippedPeriods": [],
        "perTermFees": [{
            "period": 1,
            "feeCents": 4_758,
            "label": "Late Fee"
        }],
        "balanceModifications": [],
        "deposits": [
            {
                "id": "D0",
                "effectiveDate": "2026-02-24",
                "amountCents": 2_939,
                "channel": "ACH",
                "active": true,
                "refunds": []
            },
            {
                "id": "D1",
                "effectiveDate": "2025-11-21",
                "amountCents": 4_841,
                "channel": "ACH",
                "active": true,
                "refunds": [{
                    "id": "RF1",
                    "effectiveDate": "2025-11-26",
                    "amountCents": 2_415,
                    "reason": "PartialRefund"
                }]
            }
        ]
    });
    let inp = parse_in(loan.clone());
    let rep = eval_cert(loan, "f3_622");
    assert_eq!(rep.summary.payoff_quote_cents, 28_687);
    assert_eq!(rep.summary.total_paid_fees_cents, 4_758);
    assert_eq!(rep.summary.total_paid_principal_cents, 607);
    assert_eq!(rep.summary.total_paid_interest_cents, 0);

    // Tamper-killer: inflating a bill's paid_interest_cents + total_paid_cents beyond dated_fee_gap_cap fails INV_BILL_CONSERVATION.
    let mut bad = rep;
    bad.bills[3].paid_interest_cents += 4_000;
    bad.bills[3].total_paid_cents += 4_000;
    let cert_bad = verify_servicing_report_invariants(&inp, &bad).unwrap();
    assert_eq!(cert_bad.status, "INVARIANT_FAILED");
    assert!(
        cert_bad
            .invariants
            .iter()
            .any(|inv| !inv.passed && inv.id == "INV_BILL_CONSERVATION"),
        "expected INV_BILL_CONSERVATION failure: {:?}",
        cert_bad.invariants
    );
}

#[test]
fn mob_semi_monthly_30_360_uneven_halves_split_refund_and_handoff() {
    let base_deposits = vec![
        json!({"id": "P0", "effectiveDate": "2025-09-30", "amountCents": 40_123}),
        json!({"id": "P1", "effectiveDate": "2025-10-31", "amountCents": 40_123}),
        json!({"id": "P2", "effectiveDate": "2025-11-30", "amountCents": 40_123}),
        json!({"id": "P3", "effectiveDate": "2025-12-31", "amountCents": 21_243}),
        json!({"id": "P4", "effectiveDate": "2026-01-16", "amountCents": 21_243}),
        json!({"id": "P5", "effectiveDate": "2026-01-31", "amountCents": 21_243}),
        json!({"id": "P6", "effectiveDate": "2026-02-16", "amountCents": 21_243}),
        json!({"id": "P7", "effectiveDate": "2026-02-28", "amountCents": 21_243}),
        json!({"id": "P8", "effectiveDate": "2026-03-16", "amountCents": 21_243}),
    ];
    let back = json!([{"id": "R", "effectiveDate": "2026-02-03", "amountCents": 21_243}]);

    // 1. Exact SEED=20270101 loan across both THIRTY_360_US and THIRTY_360, refund on first and second deposit.
    for conv in ["THIRTY_360_US", "THIRTY_360"] {
        let base_loan = json!({
            "id": "L",
            "name": "L",
            "startDate": "2025-08-31",
            "snapshotDate": "2026-03-17",
            "principalCents": 460_000,
            "annualRatePct": 8.51,
            "termMonths": 12,
            "billingModel": "MONTHLY_ON_BALANCE",
            "convention": conv,
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "contractPaymentCents": 40_123,
            "changes": [{
                "type": "FREQUENCY",
                "id": "c",
                "effectiveDate": "2025-12-18",
                "paymentFrequency": "SEMI_MONTHLY",
                "firstDueDate": "2025-12-31"
            }],
            "deposits": base_deposits
        });
        let r_base = eval_cert(base_loan.clone(), &format!("seed_20270101_base_{conv}"));
        assert_eq!(r_base.summary.payoff_quote_cents, 228_833, "{conv}");

        for on_first in [true, false] {
            let mut deps = base_deposits.clone();
            if on_first {
                deps[5]["refunds"] = back.clone();
                deps.insert(
                    6,
                    json!({"id": "again", "effectiveDate": "2026-01-31", "amountCents": 21_243}),
                );
            } else {
                deps.insert(
                    6,
                    json!({"id": "again", "effectiveDate": "2026-01-31", "amountCents": 21_243, "refunds": back}),
                );
            }
            let mut with_loan = base_loan.clone();
            with_loan["deposits"] = json!(deps);
            let r_with = eval_cert(
                with_loan.clone(),
                &format!("seed_20270101_with_{conv}_{on_first}"),
            );
            let b7 = &r_with.bills[6];
            assert_eq!(b7.bill_no, 7);
            assert_eq!(b7.due_date, "2026-02-16");
            assert_eq!(b7.paid_interest_cents, 1_012, "{conv} on_first={on_first}");
            assert!(
                r_with.summary.payoff_quote_cents <= 228_833,
                "{conv} on_first={on_first}: payoff {} > 228833",
                r_with.summary.payoff_quote_cents
            );
            assert_eq!(r_with.summary.total_past_due_cents, 0);
            assert_eq!(r_with.highlights.days_past_due, 0);

            // 2. Mid-period hand-off on 2026-02-05 -> 2026-03-17 matches uninterrupted run within 1c.
            let mut handoff_src = with_loan.clone();
            handoff_src["snapshotDate"] = json!("2026-02-05");
            handoff_src["deposits"] = json!(deps
                .iter()
                .filter(|d| d["effectiveDate"].as_str().unwrap() <= "2026-02-05")
                .cloned()
                .collect::<Vec<_>>());
            let r_snap = eval_cert(
                handoff_src,
                &format!("seed_20270101_snap_{conv}_{on_first}"),
            );
            let opening = r_snap.closing_snapshot.clone();
            let after_deps: Vec<_> = deps
                .iter()
                .filter(|d| d["effectiveDate"].as_str().unwrap() > "2026-02-05")
                .cloned()
                .collect();
            let second_loan = json!({
                "id": "L",
                "name": "L",
                "startDate": "2026-02-05",
                "snapshotDate": "2026-03-17",
                "principalCents": opening.principal_cents,
                "annualRatePct": 8.51,
                "termMonths": opening.payments_left,
                "paymentFrequency": opening.payment_frequency,
                "billingModel": "MONTHLY_ON_BALANCE",
                "convention": conv,
                "roundingMode": "ROUND_HALF_UP",
                "allocationStrategy": "FIFO",
                "contractPaymentCents": opening.regular_payment_cents,
                "opening": opening,
                "deposits": after_deps
            });
            let r_second = eval_cert(
                second_loan,
                &format!("seed_20270101_handoff_{conv}_{on_first}"),
            );
            assert!(
                (r_second.summary.payoff_quote_cents - r_with.summary.payoff_quote_cents).abs() <= 1,
                "{conv} on_first={on_first}: handoff payoff {} vs {}",
                r_second.summary.payoff_quote_cents,
                r_with.summary.payoff_quote_cents
            );
            assert!(
                (r_second.summary.remaining_principal_cents
                    - r_with.summary.remaining_principal_cents)
                    .abs()
                    <= 1,
                "{conv} on_first={on_first}: handoff principal {} vs {}",
                r_second.summary.remaining_principal_cents,
                r_with.summary.remaining_principal_cents
            );
        }
    }

    // 3. Uneven dueDays [1, 15] under both THIRTY_360 and THIRTY_360_US: $1.00 extra BY_DAYS & double-pay+refund never raise payoff.
    for conv in ["THIRTY_360", "THIRTY_360_US"] {
        let base_15 = json!({
            "id": "U15",
            "name": "U15",
            "startDate": "2026-01-01",
            "snapshotDate": "2026-02-01",
            "principalCents": 1_000_000,
            "annualRatePct": 12.0,
            "termMonths": 12,
            "paymentFrequency": "SEMI_MONTHLY",
            "dueDays": [1, 15],
            "billingModel": "MONTHLY_ON_BALANCE",
            "convention": conv,
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "earlyPaymentWindowDays": 0,
            "partialMonths": "BY_DAYS",
            "deposits": []
        });
        let p1 = eval_cert(base_15.clone(), &format!("u15_p1_{conv}")).bills[0].remaining_due_cents;
        let mut base_paid = base_15.clone();
        base_paid["deposits"] = json!([{"id": "P1", "effectiveDate": "2026-01-15", "amountCents": p1}]);
        let r_base = eval_cert(base_paid.clone(), &format!("u15_base_{conv}"));

        let mut extra = base_15.clone();
        extra["deposits"] = json!([
            {"id": "P1", "effectiveDate": "2026-01-15", "amountCents": p1},
            {"id": "E", "effectiveDate": "2026-01-20", "amountCents": 100, "extraPrincipalRule": "BY_DAYS"}
        ]);
        let r_extra = eval_cert(extra.clone(), &format!("u15_extra_{conv}"));
        assert!(
            r_base.summary.payoff_quote_cents - r_extra.summary.payoff_quote_cents >= 100,
            "{conv} [1,15]: $1 extra should save >= $1.00 (base={} extra={})",
            r_base.summary.payoff_quote_cents,
            r_extra.summary.payoff_quote_cents
        );
        if conv == "THIRTY_360_US" {
            // Tamper-killer (a): changing ADR 0007 split line days from actual 12 to 30/360 11 fails INV_CALENDAR_ISDA_30U360.
            let mut bad = r_extra.clone();
            let line = bad
                .accrual_lines
                .iter_mut()
                .find(|l| l.from_date == "2026-01-20" && l.to_date == "2026-02-01")
                .expect("split line 2026-01-20..2026-02-01");
            assert_eq!(line.days, 12);
            line.days = 11;
            let cert_bad = verify_servicing_report_invariants(&parse_in(extra), &bad).unwrap();
            assert_eq!(cert_bad.status, "INVARIANT_FAILED");
            assert!(
                cert_bad
                    .invariants
                    .iter()
                    .any(|inv| !inv.passed && inv.id == "INV_CALENDAR_ISDA_30U360"),
                "expected INV_CALENDAR_ISDA_30U360 failure: {:?}",
                cert_bad.invariants
            );
        }

        let mut dbl = base_15.clone();
        dbl["partialMonths"] = json!("WHOLE");
        dbl["deposits"] = json!([
            {"id": "P1", "effectiveDate": "2026-01-15", "amountCents": p1},
            {"id": "P2", "effectiveDate": "2026-01-15", "amountCents": p1, "refunds": [{"id": "R", "effectiveDate": "2026-01-18", "amountCents": p1}]}
        ]);
        let r_dbl = eval_cert(dbl, &format!("u15_dbl_{conv}"));
        assert!(
            r_dbl.summary.payoff_quote_cents < r_base.summary.payoff_quote_cents,
            "{conv} [1,15]: double-pay+refund {} must be < base {}",
            r_dbl.summary.payoff_quote_cents,
            r_base.summary.payoff_quote_cents
        );
    }

    // 4. Control: equal-half [15, 31] and monthly stay exact 30/360 and CERTIFIED.
    let eq_half = json!({
        "id": "EQ1531",
        "name": "EQ1531",
        "startDate": "2025-12-31",
        "snapshotDate": "2026-03-15",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 24,
        "paymentFrequency": "SEMI_MONTHLY",
        "dueDays": [15, 31],
        "billingModel": "MONTHLY_ON_BALANCE",
        "convention": "THIRTY_360_US",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "deposits": [
            {"id": "P1", "effectiveDate": "2026-01-15", "amountCents": 44_321},
            {"id": "P2", "effectiveDate": "2026-01-15", "amountCents": 44_321, "refunds": [{"id": "R", "effectiveDate": "2026-01-17", "amountCents": 44_321}]}
        ]
    });
    let r_eq_base = eval_cert(
        {
            let mut l = eq_half.clone();
            l["deposits"] = json!([{"id": "P1", "effectiveDate": "2026-01-15", "amountCents": 44_321}]);
            l
        },
        "eq1531_base",
    );
    let r_eq_dbl = eval_cert(eq_half.clone(), "eq1531_dbl");
    assert!(r_eq_dbl.summary.payoff_quote_cents < r_eq_base.summary.payoff_quote_cents);
    // Tamper-killer (b): changing a non-ADR-0007 equal-half [15, 31] THIRTY_360_US line's days fails INV_CALENDAR_ISDA_30U360.
    let mut bad_eq = r_eq_dbl.clone();
    let eq_line = bad_eq
        .accrual_lines
        .iter_mut()
        .find(|l| l.from_date == "2026-01-17" && l.to_date == "2026-01-31")
        .expect("equal-half split line 2026-01-17..2026-01-31");
    eq_line.days += 1;
    let cert_bad_eq = verify_servicing_report_invariants(&parse_in(eq_half), &bad_eq).unwrap();
    assert_eq!(cert_bad_eq.status, "INVARIANT_FAILED");
    assert!(
        cert_bad_eq
            .invariants
            .iter()
            .any(|inv| !inv.passed && inv.id == "INV_CALENDAR_ISDA_30U360"),
        "expected INV_CALENDAR_ISDA_30U360 failure on equal-half [15, 31]: {:?}",
        cert_bad_eq.invariants
    );
}
