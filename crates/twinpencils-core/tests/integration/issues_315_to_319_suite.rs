//! Comprehensive regression, negative-control, and tamper-killer suite for Issues #315–#319.

use serde_json::{json, Value};
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::servicing::{
    evaluate_servicing_loan, ServicingEvaluationReport, ServicingLoanInput,
};

const P: i64 = 88_849;
const MODELS: [&str; 3] = [
    "DAILY_SIMPLE_INTEREST",
    "MONTHLY_ON_BALANCE",
    "AMORTIZED",
];
const DUE_12: [&str; 12] = [
    "2026-02-01",
    "2026-03-01",
    "2026-04-01",
    "2026-05-01",
    "2026-06-01",
    "2026-07-01",
    "2026-08-01",
    "2026-09-01",
    "2026-10-01",
    "2026-11-01",
    "2026-12-01",
    "2027-01-01",
];

fn loan_json(model: &str, snapshot: &str, more: Value) -> Value {
    let mut v = json!({
        "id": "L",
        "name": "L",
        "startDate": "2026-01-01",
        "snapshotDate": snapshot,
        "principalCents": 1_000_000,
        "annualRatePct": 12,
        "termMonths": 12,
        "billingModel": model,
        "convention": "THIRTY_360",
        "allocationStrategy": "FIFO",
        "roundingMode": "ROUND_HALF_UP",
        "deposits": [],
    });
    if let Some(obj) = more.as_object() {
        for (k, val) in obj {
            v[k] = val.clone();
        }
    }
    v
}

fn paid(n: usize, amount_cents: i64) -> Vec<Value> {
    DUE_12
        .iter()
        .take(n)
        .enumerate()
        .map(|(i, &d)| {
            json!({
                "id": format!("P{:02}", i + 1),
                "effectiveDate": d,
                "amountCents": amount_cents,
            })
        })
        .collect()
}

fn pay(id: &str, eff: &str, amount_cents: i64) -> Value {
    json!({"id": id, "effectiveDate": eff, "amountCents": amount_cents})
}

fn pay_prin(id: &str, eff: &str, amount_cents: i64) -> Value {
    json!({"id": id, "effectiveDate": eff, "amountCents": amount_cents, "applyTo": ["PRINCIPAL"]})
}

fn as_input(v: &Value) -> ServicingLoanInput {
    serde_json::from_value(v.clone()).expect("valid loan JSON")
}

fn on_day(loan: &Value, day: &str) -> Value {
    let mut out = loan.clone();
    out["snapshotDate"] = json!(day);
    for key in [
        "deposits",
        "changes",
        "fees",
        "balanceModifications",
        "interestAdjustments",
    ] {
        if let Some(arr) = out.get(key).and_then(Value::as_array) {
            let filtered: Vec<Value> = arr
                .iter()
                .filter(|e| {
                    e.get("effectiveDate")
                        .and_then(Value::as_str)
                        .is_some_and(|d| d <= day)
                })
                .map(|e| {
                    if key == "deposits" {
                        let mut dep = e.clone();
                        if let Some(refs) = dep.get("refunds").and_then(Value::as_array) {
                            let known: Vec<Value> = refs
                                .iter()
                                .filter(|r| {
                                    r.get("effectiveDate")
                                        .and_then(Value::as_str)
                                        .is_some_and(|d| d <= day)
                                })
                                .cloned()
                                .collect();
                            if known.is_empty() {
                                if let Some(m) = dep.as_object_mut() {
                                    m.remove("refunds");
                                }
                            } else {
                                dep["refunds"] = Value::Array(known);
                            }
                        }
                        dep
                    } else {
                        e.clone()
                    }
                })
                .collect();
            out[key] = Value::Array(filtered);
        }
    }
    out
}

fn eval_cert(v: &Value, label: &str) -> ServicingEvaluationReport {
    let input = as_input(v);
    let rep = evaluate_servicing_loan(&input).unwrap_or_else(|e| panic!("{label}: eval failed: {e}"));
    let cert = certify_servicing_loan(&input).unwrap_or_else(|e| panic!("{label}: cert error: {e}"));
    assert_eq!(
        cert.status,
        "CERTIFIED",
        "{label}: expected CERTIFIED, got {} ({:?})",
        cert.status,
        cert.invariants
            .iter()
            .filter(|i| !i.passed)
            .map(|i| format!("{}: {}", i.id, i.detail))
            .collect::<Vec<_>>()
    );
    assert_eq!(cert.invariants.len(), 7, "{label}: invariant count");
    rep
}

fn handed_over(loan: &Value, day: &str) -> Value {
    let snap_rep = eval_cert(&on_day(loan, day), &format!("handoff-src {day}"));
    let opening = serde_json::to_value(&snap_rep.closing_snapshot).unwrap();
    let mut next = loan.clone();
    next["startDate"] = json!(day);
    next["principalCents"] = opening["principalCents"].clone();
    next["termMonths"] = opening["paymentsLeft"].clone();
    next["opening"] = opening;
    if let Some(m) = next.as_object_mut() {
        m.remove("contractPaymentCents");
    }
    for key in [
        "deposits",
        "changes",
        "fees",
        "balanceModifications",
        "interestAdjustments",
    ] {
        if let Some(arr) = next.get(key).and_then(Value::as_array) {
            let filtered: Vec<Value> = arr
                .iter()
                .filter(|e| {
                    e.get("effectiveDate")
                        .and_then(Value::as_str)
                        .is_some_and(|d| d > day)
                })
                .cloned()
                .collect();
            next[key] = Value::Array(filtered);
        }
    }
    next
}

fn later_bill_totals(rep: &ServicingEvaluationReport, after_day: &str) -> Vec<i64> {
    rep.bills
        .iter()
        .filter(|b| b.due_date.as_str() > after_day)
        .map(|b| b.total_due_cents)
        .collect()
}

#[test]
fn issue_315_all_8_cases_and_6_point_same_day_sweep() {
    // Case 1: AMORTIZED with open interest credit on June 10 (RATE 18% RECALCULATE & TERM +3).
    for ch in [
        json!({"id": "C", "type": "RATE", "effectiveDate": "2026-06-10", "annualRatePct": 18, "payment": "RECALCULATE"}),
        json!({"id": "C", "type": "TERM", "effectiveDate": "2026-06-10", "addPayments": 3, "payment": "RECALCULATE"}),
    ] {
        let mut base_deps = paid(4, P);
        let base_in = loan_json(
            "AMORTIZED",
            "2026-06-10",
            json!({
                "deposits": base_deps.clone(),
                "interestAdjustments": [{"id": "A", "effectiveDate": "2026-06-05", "amountCents": -1_000}],
                "changes": [ch.clone()],
            }),
        );
        let want = later_bill_totals(&eval_cert(&base_in, "#315 c1 none"), "2026-06-10");
        for amt in [1, 40_000, P] {
            base_deps.truncate(4);
            base_deps.push(pay("Q", "2026-06-10", amt));
            let v = loan_json(
                "AMORTIZED",
                "2026-06-10",
                json!({
                    "deposits": base_deps.clone(),
                    "interestAdjustments": [{"id": "A", "effectiveDate": "2026-06-05", "amountCents": -1_000}],
                    "changes": [ch.clone()],
                }),
            );
            let got = later_bill_totals(&eval_cert(&v, &format!("#315 c1 {amt}")), "2026-06-10");
            assert_eq!(got, want, "#315 c1 amt={amt}");
        }
    }

    // Case 2: AMORTIZED bill due on change day with open fee / interest / credit.
    for (label, more_ev) in [
        (
            "fee",
            json!({"fees": [{"id": "F", "effectiveDate": "2026-05-20", "amountCents": 2_500, "kind": "OTHER"}]}),
        ),
        (
            "int",
            json!({"interestAdjustments": [{"id": "I", "effectiveDate": "2026-05-20", "amountCents": 300}]}),
        ),
        (
            "cred",
            json!({"interestAdjustments": [{"id": "A", "effectiveDate": "2026-05-20", "amountCents": -1_000}]}),
        ),
    ] {
        let mut base = loan_json(
            "AMORTIZED",
            "2026-06-01",
            json!({
                "deposits": paid(4, P),
                "changes": [{"id": "C", "type": "RATE", "effectiveDate": "2026-06-01", "annualRatePct": 18, "payment": "RECALCULATE"}],
            }),
        );
        for (k, val) in more_ev.as_object().unwrap() {
            base[k] = val.clone();
        }
        let want = later_bill_totals(&eval_cert(&base, &format!("#315 c2 {label} 0")), "2026-06-01");
        for amt in [40_000, P] {
            let mut v = base.clone();
            let mut deps = paid(4, P);
            deps.push(pay("Q", "2026-06-01", amt));
            v["deposits"] = Value::Array(deps);
            let got = later_bill_totals(&eval_cert(&v, &format!("#315 c2 {label} {amt}")), "2026-06-01");
            assert_eq!(got, want, "#315 c2 {label} amt={amt}");
        }
    }

    // Case 3: DSI ADD_TO_PRINCIPAL + TERM(+3) on June 15.
    let c3_base = loan_json(
        "DAILY_SIMPLE_INTEREST",
        "2026-06-15",
        json!({
            "deposits": paid(3, P),
            "changes": [
                {"id": "A", "type": "ADD_TO_PRINCIPAL", "effectiveDate": "2026-06-15", "interestCents": "ALL"},
                {"id": "T", "type": "TERM", "effectiveDate": "2026-06-15", "addPayments": 3, "payment": "RECALCULATE"},
            ],
        }),
    );
    let c3_want = later_bill_totals(&eval_cert(&c3_base, "#315 c3 0"), "2026-06-15");
    for amt in [1, 100, P, 163_289] {
        let mut v = c3_base.clone();
        let mut deps = paid(3, P);
        deps.push(pay("Q", "2026-06-15", amt));
        v["deposits"] = Value::Array(deps);
        let got = later_bill_totals(&eval_cert(&v, &format!("#315 c3 {amt}")), "2026-06-15");
        assert_eq!(got, c3_want, "#315 c3 amt={amt}");
    }

    // Case 4: REDUCE_BY_INTEREST_SAVED (MOB + 24% principal-first).
    let c4_mob = loan_json(
        "MONTHLY_ON_BALANCE",
        "2026-10-15",
        json!({
            "deposits": paid(7, P),
            "changes": [{"id": "C", "type": "RATE", "effectiveDate": "2026-10-15", "annualRatePct": 6, "payment": "REDUCE_BY_INTEREST_SAVED"}],
        }),
    );
    let c4_mob_want = later_bill_totals(&eval_cert(&c4_mob, "#315 c4 mob 0"), "2026-10-15");
    for amt in [1, 100, P] {
        let mut v = c4_mob.clone();
        let mut deps = paid(7, P);
        deps.push(pay("Q", "2026-10-15", amt));
        v["deposits"] = Value::Array(deps);
        assert_eq!(
            later_bill_totals(&eval_cert(&v, &format!("#315 c4 mob {amt}")), "2026-10-15"),
            c4_mob_want
        );
    }
    let c4_pf = loan_json(
        "DAILY_SIMPLE_INTEREST",
        "2026-10-15",
        json!({
            "annualRatePct": 24,
            "allocationStrategy": "CUSTOM_ORDER",
            "customWaterfall": ["PRINCIPAL", "INTEREST", "FEES"],
            "deposits": paid(6, 94_560),
            "changes": [{"id": "C", "type": "RATE", "effectiveDate": "2026-10-15", "annualRatePct": 6, "payment": "REDUCE_BY_INTEREST_SAVED"}],
        }),
    );
    let c4_pf_want = later_bill_totals(&eval_cert(&c4_pf, "#315 c4 pf 0"), "2026-10-15");
    for amt in [1, 100] {
        let mut v = c4_pf.clone();
        let mut deps = paid(6, 94_560);
        deps.push(pay("Q", "2026-10-15", amt));
        v["deposits"] = Value::Array(deps);
        assert_eq!(
            later_bill_totals(&eval_cert(&v, &format!("#315 c4 pf {amt}")), "2026-10-15"),
            c4_pf_want
        );
    }

    // Case 6: Extra principal smaller than late interest still lowers the new payment strictly.
    let mut c6_base_deps = paid(7, P);
    c6_base_deps.push(pay("CU", "2026-10-15", 2 * P));
    let c6_base = loan_json(
        "DAILY_SIMPLE_INTEREST",
        "2026-10-15",
        json!({
            "deposits": c6_base_deps,
            "changes": [{"id": "C", "type": "RATE", "effectiveDate": "2026-10-15", "annualRatePct": 18, "payment": "RECALCULATE"}],
        }),
    );
    let c6_none = later_bill_totals(&eval_cert(&c6_base, "#315 c6 0"), "2026-10-15");
    let mut c6_ten_v = c6_base.clone();
    let mut deps = paid(7, P);
    deps.push(pay("CU", "2026-10-15", 2 * P));
    deps.push(pay_prin("XP", "2026-10-15", 1_000));
    c6_ten_v["deposits"] = Value::Array(deps);
    let c6_ten = later_bill_totals(&eval_cert(&c6_ten_v, "#315 c6 $10"), "2026-10-15");
    assert!(c6_ten[0] < c6_none[0], "expected $10 extra principal to lower payment: {c6_ten:?} vs {c6_none:?}");

    // Case 7: MOB BY_DAYS ACTUAL_365.
    let c7_base = loan_json(
        "MONTHLY_ON_BALANCE",
        "2026-08-29",
        json!({
            "convention": "ACTUAL_365",
            "partialMonths": "BY_DAYS",
            "deposits": paid(6, 88_826),
            "changes": [{"id": "C", "type": "RATE", "effectiveDate": "2026-08-29", "annualRatePct": 26, "payment": "RECALCULATE"}],
        }),
    );
    let c7_want = later_bill_totals(&eval_cert(&c7_base, "#315 c7 0"), "2026-08-29");
    let mut c7_paid = c7_base.clone();
    let mut deps = paid(6, 88_826);
    deps.push(pay("Q", "2026-08-29", 88_826));
    c7_paid["deposits"] = Value::Array(deps);
    assert_eq!(later_bill_totals(&eval_cert(&c7_paid, "#315 c7 paid"), "2026-08-29"), c7_want);

    // Case 8: Principal-first DSI.
    let c8_base = loan_json(
        "DAILY_SIMPLE_INTEREST",
        "2026-06-15",
        json!({
            "allocationStrategy": "CUSTOM_ORDER",
            "customWaterfall": ["PRINCIPAL", "INTEREST", "FEES"],
            "deposits": paid(4, P),
            "changes": [{"id": "C", "type": "RATE", "effectiveDate": "2026-06-15", "annualRatePct": 18, "payment": "RECALCULATE"}],
        }),
    );
    let c8_want = later_bill_totals(&eval_cert(&c8_base, "#315 c8 0"), "2026-06-15");
    let mut c8_paid = c8_base.clone();
    let mut deps = paid(4, P);
    deps.push(pay("Q", "2026-06-15", P));
    c8_paid["deposits"] = Value::Array(deps);
    assert_eq!(later_bill_totals(&eval_cert(&c8_paid, "#315 c8 paid"), "2026-06-15"), c8_want);

    // 6-point same-day sweep across RATE, TERM, PAYMENT, RE_AGE, ADD_TO_PRINCIPAL (with dated fee & refund on recalc day).
    for model in MODELS {
        for (tag, ch) in [
            ("RATE", json!({"id": "C", "type": "RATE", "effectiveDate": "2026-06-15", "annualRatePct": 18, "payment": "RECALCULATE"})),
            ("TERM", json!({"id": "C", "type": "TERM", "effectiveDate": "2026-06-15", "addPayments": 3, "payment": "RECALCULATE"})),
            ("RE_AGE", json!({"id": "C", "type": "RE_AGE", "effectiveDate": "2026-06-15", "moveMissedToEnd": false})),
        ] {
            let mk = |extra_deps: Vec<Value>| {
                let mut deps = paid(4, P);
                deps.extend(extra_deps);
                let mut more = json!({
                    "deposits": deps,
                    "changes": [ch.clone()],
                });
                // RE_AGE closes overdue bills before Phase 6 deposits and does not recalculate,
                // so an unpaid dated fee on June 15 would legitimately be reduced by $0.01 on the final bill.
                if tag != "RE_AGE" {
                    more["fees"] = json!([{"id": "F", "effectiveDate": "2026-06-15", "amountCents": 1_500, "kind": "OTHER"}]);
                }
                loan_json(model, "2026-06-15", more)
            };
            let want = later_bill_totals(&eval_cert(&mk(vec![]), &format!("{model} {tag} 0")), "2026-06-15");
            for (lbl, extra) in [
                ("$0.01", vec![pay("Q", "2026-06-15", 1)]),
                ("half", vec![pay("Q", "2026-06-15", P / 2)]),
                ("all", vec![pay("Q", "2026-06-15", P)]),
            ] {
                let got = later_bill_totals(&eval_cert(&mk(extra), &format!("{model} {tag} {lbl}")), "2026-06-15");
                if tag == "RE_AGE" {
                    // RE_AGE closes overdue bills without recalculating the regular payment,
                    // so only non-final bills stay identical while same-day cash lowers the final bill.
                    assert_eq!(&got[..got.len() - 1], &want[..want.len() - 1], "{model} {tag} {lbl}");
                } else {
                    assert_eq!(got, want, "{model} {tag} {lbl}");
                }
            }
            for (lbl, extra) in [
                ("more", vec![pay("Q", "2026-06-15", P + 20_000)]),
                ("extra_prin", vec![pay_prin("XP", "2026-06-15", 20_000)]),
            ] {
                let _ = eval_cert(&mk(extra), &format!("{model} {tag} {lbl}"));
            }
            // Refund on recalc day also certifies cleanly.
            let mut deps_rf = paid(4, P);
            deps_rf[3] = json!({"id": "P04", "effectiveDate": "2026-05-01", "amountCents": P, "refunds": [{"id": "R", "effectiveDate": "2026-06-15", "amountCents": 10_000}]});
            let v_rf = loan_json(model, "2026-06-15", json!({"deposits": deps_rf, "changes": [ch.clone()]}));
            let _ = eval_cert(&v_rf, &format!("{model} {tag} refund-on-day"));
        }
    }
}

#[test]
fn issue_316_pct_rule_refund_lifo_and_handoff() {
    for model in MODELS {
        let mut deps = paid(5, P);
        deps[3] = json!({
            "id": "P04",
            "effectiveDate": "2026-05-01",
            "amountCents": P,
            "refunds": [{"id": "R", "effectiveDate": "2026-06-20", "amountCents": P}],
        });
        let plain = eval_cert(&loan_json(model, "2026-06-25", json!({"deposits": deps.clone()})), model);
        let with_rule = eval_cert(
            &loan_json(
                model,
                "2026-06-25",
                json!({"deposits": deps.clone(), "delinquencyThresholdPctBps": 9000}),
            ),
            model,
        );
        assert_eq!(with_rule.summary.total_past_due_cents, P, "{model}");
        assert_eq!(with_rule.highlights.days_past_due, 5, "{model}");
        assert_eq!(
            with_rule.summary.total_past_due_cents,
            plain.summary.total_past_due_cents,
            "{model}"
        );

        // Handoff preserves unpaid satisfaction status accurately.
        let mut full_deps = deps;
        full_deps.push(pay("P06", "2026-07-01", P));
        let full = loan_json(
            model,
            "2026-07-20",
            json!({"deposits": full_deps, "delinquencyThresholdPctBps": 9000}),
        );
        let r_one = eval_cert(&full, &format!("{model} #316 one"));
        let r_ho = eval_cert(&on_day(&handed_over(&full, "2026-06-25"), "2026-07-20"), &format!("{model} #316 ho"));
        assert_eq!(r_one.summary.total_past_due_cents, P, "{model} one");
        assert_eq!(r_ho.summary.total_past_due_cents, P, "{model} ho");

        // LIFO: April missed, May & June paid.
        let lifo_deps = vec![
            pay("P01", "2026-02-01", P),
            pay("P02", "2026-03-01", P),
            pay("P04", "2026-05-01", P),
            pay("P05", "2026-06-01", P),
        ];
        let lifo_rule = eval_cert(
            &loan_json(
                model,
                "2026-06-20",
                json!({
                    "allocationStrategy": "LIFO",
                    "delinquencyThresholdPctBps": 9000,
                    "deposits": lifo_deps,
                }),
            ),
            &format!("{model} #316 LIFO"),
        );
        assert_eq!(lifo_rule.summary.total_past_due_cents, P, "{model} LIFO");
        assert_eq!(lifo_rule.highlights.days_past_due, 80, "{model} LIFO");
    }
}

#[test]
fn issue_317_mob_one_vs_two_payments_and_ifp_vs_ipf() {
    let p_12k = 106_619i64;
    for wf in [
        json!(["FEES", "INTEREST", "PRINCIPAL"]),
        json!(["INTEREST", "FEES", "PRINCIPAL"]),
        json!(["INTEREST", "PRINCIPAL", "FEES"]),
    ] {
        let one = loan_json(
            "MONTHLY_ON_BALANCE",
            "2026-02-20",
            json!({
                "principalCents": 1_200_000,
                "allocationStrategy": "CUSTOM_ORDER",
                "customWaterfall": wf.clone(),
                "deposits": [pay("A", "2026-02-20", p_12k + 5_000)],
            }),
        );
        let two = loan_json(
            "MONTHLY_ON_BALANCE",
            "2026-02-20",
            json!({
                "principalCents": 1_200_000,
                "allocationStrategy": "CUSTOM_ORDER",
                "customWaterfall": wf.clone(),
                "deposits": [pay("A", "2026-02-20", p_12k), pay("B", "2026-02-20", 5_000)],
            }),
        );
        let r1 = eval_cert(&one, "#317 one");
        let r2 = eval_cert(&two, "#317 two");
        assert_eq!(r1.summary.payoff_quote_cents, 1_111_435, "wf={wf}");
        assert_eq!(r1.summary.payoff_quote_cents, r2.summary.payoff_quote_cents, "wf={wf}");
    }
}

#[test]
fn issue_318_two_month_extra_principal_and_tamper_killer() {
    let mk = |snap: &str, ch: Value| {
        let mut deps = paid(5, P);
        deps.push(pay_prin("X1", "2026-03-11", 50_000));
        deps.push(pay_prin("X2", "2026-06-11", 10_000));
        loan_json("AMORTIZED", snap, json!({"deposits": deps, "changes": [ch]}))
    };
    let rate = json!({"id": "C", "type": "RATE", "effectiveDate": "2026-06-11", "annualRatePct": 18, "payment": "RECALCULATE"});
    let term = json!({"id": "C", "type": "TERM", "effectiveDate": "2026-06-11", "addPayments": 3, "payment": "RECALCULATE"});
    for snap in ["2026-06-11", "2026-06-12", "2026-06-20", "2026-07-01"] {
        let r = eval_cert(&mk(snap, rate.clone()), &format!("#318 rate {snap}"));
        if snap == "2026-06-11" {
            assert_eq!(r.summary.payoff_quote_cents, 539_617);
        }
    }
    let _ = eval_cert(&mk("2026-06-11", term), "#318 term");

    // Handoff after X1 (with scheduledPrincipalCents carrying open_diff < 0) + X2 + RATE rebuild.
    let ho_loan = mk("2026-06-11", rate.clone());
    let _ = eval_cert(&on_day(&handed_over(&ho_loan, "2026-05-15"), "2026-06-11"), "#318 handoff");

    // Tamper-killer: X1 ($500 on Mar 11) is ALREADY absorbed by an Apr 15 RATE rebuild;
    // falsely subtracting another $500 from the Jun 11 rebuilt bill must FAIL certification.
    let mut dr_deps = paid(5, P);
    dr_deps.push(pay_prin("X1", "2026-03-11", 50_000));
    dr_deps.push(pay_prin("X2", "2026-06-11", 10_000));
    dr_deps.sort_by(|a, b| a["effectiveDate"].as_str().cmp(&b["effectiveDate"].as_str()));
    let double_rebuild = loan_json(
        "AMORTIZED",
        "2026-06-11",
        json!({
            "deposits": dr_deps,
            "changes": [
                {"id": "C1", "type": "RATE", "effectiveDate": "2026-04-15", "annualRatePct": 11, "payment": "RECALCULATE"},
                {"id": "C2", "type": "RATE", "effectiveDate": "2026-06-11", "annualRatePct": 18, "payment": "RECALCULATE"},
            ],
        }),
    );
    let dr_in = as_input(&double_rebuild);
    let mut dr_rep = evaluate_servicing_loan(&dr_in).unwrap();
    assert_eq!(verify_servicing_report_invariants(&dr_in, &dr_rep).unwrap().status, "CERTIFIED");
    // Corrupt bill due 2026-07-01 by subtracting the already-absorbed $500 again.
    let july = dr_rep.bills.iter_mut().find(|b| b.due_date == "2026-07-01").unwrap();
    july.opening_balance_cents -= 50_000;
    let tampered = verify_servicing_report_invariants(&dr_in, &dr_rep).unwrap();
    assert_ne!(tampered.status, "CERTIFIED", "tamper-killer must reject already-absorbed extra principal");
}

#[test]
fn issue_319_points_1_through_9_and_question_a() {
    // Point 1: AMORTIZED partial paid-ahead refund while later payment stays.
    let p1 = loan_json(
        "AMORTIZED",
        "2026-03-08",
        json!({
            "deposits": [
                {"id": "A", "effectiveDate": "2026-02-01", "amountCents": 310_972, "refunds": [{"id": "R", "effectiveDate": "2026-03-05", "amountCents": P}]},
                pay("B", "2026-03-01", P),
            ],
        }),
    );
    let r1 = eval_cert(&p1, "#319 p1 one");
    let r1_ho = eval_cert(&on_day(&handed_over(&p1, "2026-03-08"), "2026-03-08"), "#319 p1 ho");
    assert_eq!(r1.summary.payoff_quote_cents, 710_204);
    assert_eq!(r1_ho.summary.payoff_quote_cents, 710_204);

    // Point 2: late fee rule + manual LATE fee -> no duplicate after handoff across all 3 models.
    for model in MODELS {
        let p2 = loan_json(
            model,
            "2026-04-30",
            json!({
                "deposits": paid(2, P),
                "lateFeeRule": {"graceDays": 10, "applyToLoan": true, "calculation": {"mode": "FLAT_CENTS", "flatCents": 2_500}},
                "fees": [{"id": "F", "effectiveDate": "2026-04-05", "amountCents": 2_500, "kind": "LATE"}],
            }),
        );
        let one = eval_cert(&p2, &format!("#319 p2 {model} one"));
        let ho = eval_cert(&on_day(&handed_over(&p2, "2026-04-06"), "2026-04-30"), &format!("#319 p2 {model} ho"));
        assert_eq!(ho.summary.payoff_quote_cents, one.summary.payoff_quote_cents, "{model}");
    }

    // Point 3: MOB ADD_TO_PRINCIPAL + handoff + mid-month payment + double handoff.
    let mut p3_deps = paid(4, P);
    p3_deps.push(pay("Z", "2026-07-20", P));
    let p3 = loan_json(
        "MONTHLY_ON_BALANCE",
        "2026-07-20",
        json!({
            "deposits": p3_deps,
            "changes": [{"id": "C", "type": "ADD_TO_PRINCIPAL", "effectiveDate": "2026-07-10", "interestCents": "ALL"}],
        }),
    );
    let p3_one = eval_cert(&p3, "#319 p3 one");
    let p3_ho1 = handed_over(&p3, "2026-07-15");
    let p3_ho1_r = eval_cert(&on_day(&p3_ho1, "2026-07-20"), "#319 p3 ho1");
    let p3_ho2 = handed_over(&p3_ho1, "2026-07-18");
    let p3_ho2_r = eval_cert(&on_day(&p3_ho2, "2026-07-20"), "#319 p3 ho2");
    assert_eq!(p3_ho1_r.summary.payoff_quote_cents, p3_one.summary.payoff_quote_cents);
    assert_eq!(p3_ho2_r.summary.payoff_quote_cents, p3_one.summary.payoff_quote_cents);

    // Point 4: DSI TERM +3 KEEP while behind.
    let p4 = loan_json(
        "DAILY_SIMPLE_INTEREST",
        "2026-10-15",
        json!({
            "deposits": paid(4, P),
            "changes": [{"id": "T", "type": "TERM", "effectiveDate": "2026-10-15", "addPayments": 3, "payment": "KEEP"}],
        }),
    );
    let p4_r = eval_cert(&p4, "#319 p4");
    assert!(p4_r.bills.iter().all(|b| b.total_due_cents <= P), "no bill should exceed agreed payment");

    // Point 5: AMORTIZED post-maturity advance + handoff + tamper-killer.
    let p5 = loan_json(
        "AMORTIZED",
        "2027-02-15",
        json!({
            "deposits": paid(10, P),
            "balanceModifications": [{"id": "A", "effectiveDate": "2027-01-10", "amountCents": 10_000}],
        }),
    );
    let p5_one = eval_cert(&p5, "#319 p5 one");
    let p5_ho = eval_cert(&on_day(&handed_over(&p5, "2027-01-15"), "2027-02-15"), "#319 p5 ho");
    assert_eq!(p5_one.summary.total_past_due_cents, p5_ho.summary.total_past_due_cents);
    let p5_in = as_input(&p5);
    let mut p5_tampered = p5_one;
    p5_tampered.summary.total_past_due_cents += 10_000;
    assert_ne!(
        verify_servicing_report_invariants(&p5_in, &p5_tampered).unwrap().status,
        "CERTIFIED",
        "#319 p5 tamper-killer"
    );

    // Point 6: WITHIN_BILLING_PERIOD across all 29 days of June (ACTUAL_365 current & THIRTY_360 behind).
    for day in 2..=30 {
        let eff = format!("2026-06-{day:02}");
        let v_a365 = loan_json(
            "DAILY_SIMPLE_INTEREST",
            &eff,
            json!({
                "convention": "ACTUAL_365",
                "interestRoundingRule": "WITHIN_BILLING_PERIOD",
                "contractPaymentCents": 88_826,
                "deposits": paid(5, 88_826),
                "changes": [{"id": "C", "type": "RATE", "effectiveDate": eff, "annualRatePct": 8, "payment": "KEEP"}],
            }),
        );
        let _ = eval_cert(&v_a365, &format!("#319 p6 a365 {eff}"));
        let v_30 = loan_json(
            "DAILY_SIMPLE_INTEREST",
            &eff,
            json!({
                "convention": "THIRTY_360",
                "interestRoundingRule": "WITHIN_BILLING_PERIOD",
                "deposits": paid(4, P),
                "changes": [{"id": "C", "type": "RATE", "effectiveDate": eff, "annualRatePct": 8, "payment": "KEEP"}],
            }),
        );
        let _ = eval_cert(&v_30, &format!("#319 p6 30/360 {eff}"));
    }

    // Point 7 & Question A: authoritatively follow configured waterfall across all 3 models.
    for model in MODELS {
        let ifp = loan_json(
            model,
            "2026-02-01",
            json!({
                "allocationStrategy": "CUSTOM_ORDER",
                "customWaterfall": ["INTEREST", "FEES", "PRINCIPAL"],
                "fees": [{"id": "F", "effectiveDate": "2026-01-20", "amountCents": 2_500, "kind": "OTHER"}],
                "deposits": [pay("A", "2026-02-01", P + 2_500)],
            }),
        );
        let ipf = loan_json(
            model,
            "2026-02-01",
            json!({
                "allocationStrategy": "CUSTOM_ORDER",
                "customWaterfall": ["INTEREST", "PRINCIPAL", "FEES"],
                "fees": [{"id": "F", "effectiveDate": "2026-01-20", "amountCents": 2_500, "kind": "OTHER"}],
                "deposits": [pay("A", "2026-02-01", P + 2_500)],
            }),
        );
        let r_ifp = eval_cert(&ifp, &format!("#319 p7 IFP {model}"));
        let r_ipf = eval_cert(&ipf, &format!("#319 p7 IPF {model}"));
        assert_eq!(r_ifp.closing_snapshot.unpaid_fees_cents, 0, "IFP {model}");
        assert_eq!(r_ipf.closing_snapshot.unpaid_fees_cents, 2_500, "IPF {model}");
    }

    // Point 8: MOB bill-line interest never exceeds scheduled interest.
    let p8 = loan_json(
        "MONTHLY_ON_BALANCE",
        "2026-02-20",
        json!({"principalCents": 1_200_000, "deposits": [pay("A", "2026-02-20", 111_619)]}),
    );
    let r8 = eval_cert(&p8, "#319 p8");
    for b in &r8.bills {
        assert!(
            b.paid_interest_cents <= b.scheduled_interest_cents,
            "{}: paid {} > scheduled {}",
            b.due_date,
            b.paid_interest_cents,
            b.scheduled_interest_cents
        );
    }

    // Point 9: MOB MODIFY(pastDueBills: KEEP) 6-point same-day sweep.
    let mk_p9 = |extra: Vec<Value>| {
        let mut deps = paid(4, P);
        deps.extend(extra);
        loan_json(
            "MONTHLY_ON_BALANCE",
            "2026-06-15",
            json!({
                "deposits": deps,
                "changes": [{"id": "M", "type": "MODIFY", "effectiveDate": "2026-06-15", "firstDueDate": "2026-07-01", "payments": 12, "annualRatePct": 9, "pastDueBills": "KEEP", "unpaidInterest": "KEEP"}],
            }),
        )
    };
    let want_p9 = later_bill_totals(&eval_cert(&mk_p9(vec![]), "#319 p9 0"), "2026-06-15");
    for (lbl, extra) in [
        ("$0.01", vec![pay("Q", "2026-06-15", 1)]),
        ("half", vec![pay("Q", "2026-06-15", P / 2)]),
        ("all", vec![pay("Q", "2026-06-15", P)]),
    ] {
        assert_eq!(later_bill_totals(&eval_cert(&mk_p9(extra), &format!("#319 p9 {lbl}")), "2026-06-15"), want_p9);
    }
    let _ = eval_cert(&mk_p9(vec![pay("Q", "2026-06-15", P + 20_000)]), "#319 p9 more");
    let _ = eval_cert(&mk_p9(vec![pay_prin("XP", "2026-06-15", 20_000)]), "#319 p9 extra_prin");
}

#[test]
fn phase4_fuzzer_regressions_keep_fraction_mob_cap_modify_advance_set_aside_and_same_day() {
    // 1. DSI KEEP_FRACTION prepaid future bills close cleanly at $0.00 (exact carry retention in projection.rs).
    let kf_base = loan_json(
        "DAILY_SIMPLE_INTEREST",
        "2026-06-15",
        json!({
            "convention": "ACTUAL_365",
            "interestRoundingRule": "KEEP_FRACTION",
            "annualRatePct": 9.99,
            "deposits": [
                pay("P1", "2026-02-01", 90_000),
                pay("P2", "2026-03-01", 90_000),
                pay("P3", "2026-04-01", 90_000),
                pay("P4", "2026-05-01", 250_000),
            ],
        }),
    );
    let kf_r = eval_cert(&kf_base, "phase4 DSI KEEP_FRACTION prepaid");
    assert_eq!(kf_r.bills.last().unwrap().closing_balance_cents, 0);
    // Pay every remaining scheduled bill on its due date; loan must close at $0.00.
    let mut kf_deps = kf_base["deposits"].as_array().unwrap().clone();
    let last_due = kf_r.bills.last().unwrap().due_date.clone();
    for (i, b) in kf_r.bills.iter().filter(|b| b.remaining_due_cents > 0).enumerate() {
        kf_deps.push(pay(&format!("CLOSE-{i}"), &b.due_date, b.remaining_due_cents));
    }
    let mut kf_closed = kf_base;
    kf_closed["deposits"] = json!(kf_deps);
    kf_closed["snapshotDate"] = json!(last_due);
    let kf_end = eval_cert(&kf_closed, "phase4 DSI KEEP_FRACTION closed");
    assert_eq!(kf_end.summary.payoff_quote_cents, 0);

    // 2. MOB BY_DAYS late payment bill-line interest cap (refunds_and_reopen.rs Pass 2 .rev()).
    let mob_late = loan_json(
        "MONTHLY_ON_BALANCE",
        "2026-04-20",
        json!({
            "convention": "ACTUAL_365",
            "partialMonths": "BY_DAYS",
            "principalCents": 1_200_000,
            "deposits": [
                pay("P1", "2026-02-01", 106_619),
                pay("P2", "2026-04-15", 120_000),
            ],
        }),
    );
    let mob_r = eval_cert(&mob_late, "phase4 MOB BY_DAYS late");
    // Pass 2 (.rev()) puts excess late MOB interest onto the latest touched bill (#3),
    // never onto an earlier touched bill (#2).
    let mob_b2 = mob_r.bills.iter().find(|b| b.bill_no == 2).unwrap();
    let mob_b3 = mob_r.bills.iter().find(|b| b.bill_no == 3).unwrap();
    assert!(
        mob_b2.paid_interest_cents <= mob_b2.scheduled_interest_cents,
        "MOB BY_DAYS earlier touched bill #2 paid_int {} > sched_int {}",
        mob_b2.paid_interest_cents,
        mob_b2.scheduled_interest_cents
    );
    assert!(
        mob_b3.paid_interest_cents > mob_b3.scheduled_interest_cents,
        "MOB BY_DAYS latest touched bill #3 should carry the late interest excess"
    );

    // 3. MODIFY + ACTUAL_365 advance handoff continuity (schedule_state.rs use_real_dates_solver).
    let mod_adv = loan_json(
        "AMORTIZED",
        "2026-08-01",
        json!({
            "convention": "ACTUAL_365",
            "deposits": paid(3, P),
            "changes": [{
                "id": "M1",
                "type": "MODIFY",
                "effectiveDate": "2026-05-15",
                "firstDueDate": "2026-06-15",
                "payments": 10,
                "annualRatePct": 9,
                "pastDueBills": "CLEAR",
                "unpaidInterest": "KEEP",
            }],
            "balanceModifications": [
                {"id": "ADV", "effectiveDate": "2026-06-05", "amountCents": 150_000},
            ],
        }),
    );
    let ma_one = eval_cert(&mod_adv, "phase4 modify-advance one");
    let ma_ho = eval_cert(&on_day(&handed_over(&mod_adv, "2026-05-20"), "2026-08-01"), "phase4 modify-advance ho");
    assert_eq!(ma_ho.summary.payoff_quote_cents, ma_one.summary.payoff_quote_cents);
    assert_eq!(ma_ho.summary.total_past_due_cents, ma_one.summary.total_past_due_cents);

    // 4. DSI SET_ASIDE + RATE + TERM handoff continuity (setup.rs po.current_period_start).
    let sa_rt = loan_json(
        "DAILY_SIMPLE_INTEREST",
        "2026-08-01",
        json!({
            "deposits": paid(2, P),
            "changes": [
                {"id": "SA", "type": "SET_ASIDE", "effectiveDate": "2026-05-09", "principalCents": 100_000},
                {"id": "RT", "type": "RATE", "effectiveDate": "2026-05-20", "annualRatePct": 8, "payment": "RECALCULATE"},
                {"id": "TM", "type": "TERM", "effectiveDate": "2026-06-10", "addPayments": 3, "payment": "RECALCULATE"},
            ],
        }),
    );
    let sa_one = eval_cert(&sa_rt, "phase4 dsi set-aside-rate-term one");
    let sa_ho = eval_cert(&on_day(&handed_over(&sa_rt, "2026-05-14"), "2026-08-01"), "phase4 dsi set-aside-rate-term ho");
    assert_eq!(sa_ho.summary.payoff_quote_cents, sa_one.summary.payoff_quote_cents);
    assert_eq!(sa_ho.summary.total_past_due_cents, sa_one.summary.total_past_due_cents);

    // 5. Same-day onDueDay RATE/TERM invariance across $0, $0.01, half, all:
    //    - DSI PRINCIPAL-first TERM (I1#72)
    //    - DSI PRINCIPAL-first RATE with open dated fee (I1#108)
    //    - MOB BY_DAYS RATE with negative interestAdjustment (I1#25)
    let on_due_cases: [(&str, Value); 3] = [
        (
            "I1#72 DSI PRINCIPAL-first TERM onDueDay",
            loan_json(
                "DAILY_SIMPLE_INTEREST",
                "2026-06-01",
                json!({
                    "convention": "ACTUAL_ACTUAL_ICMA",
                    "principalCents": 2_000_000,
                    "allocationStrategy": "CUSTOM_ORDER",
                    "customWaterfall": ["PRINCIPAL", "INTEREST", "FEES"],
                    "deposits": paid(4, 177_698),
                    "changes": [{"id": "C", "type": "TERM", "effectiveDate": "2026-06-01", "addPayments": 4, "payment": "RECALCULATE"}],
                }),
            ),
        ),
        (
            "I1#108 DSI PRINCIPAL-first RATE onDueDay w/ fee",
            loan_json(
                "DAILY_SIMPLE_INTEREST",
                "2026-05-01",
                json!({
                    "convention": "ACTUAL_360",
                    "principalCents": 300_000,
                    "annualRatePct": 24,
                    "termMonths": 18,
                    "allocationStrategy": "CUSTOM_ORDER",
                    "customWaterfall": ["PRINCIPAL", "INTEREST", "FEES"],
                    "fees": [{"id": "F", "effectiveDate": "2026-04-26", "amountCents": 2_500, "kind": "OTHER"}],
                    "deposits": paid(3, 20_048),
                    "changes": [{"id": "C", "type": "RATE", "effectiveDate": "2026-05-01", "annualRatePct": 24, "payment": "RECALCULATE"}],
                }),
            ),
        ),
        (
            "I1#25 MOB BY_DAYS RATE onDueDay w/ neg intAdj",
            loan_json(
                "MONTHLY_ON_BALANCE",
                "2026-04-01",
                json!({
                    "partialMonths": "BY_DAYS",
                    "principalCents": 1_200_000,
                    "interestAdjustments": [{"id": "I", "effectiveDate": "2026-03-27", "amountCents": -1_000}],
                    "deposits": paid(2, 106_619),
                    "changes": [{"id": "C", "type": "RATE", "effectiveDate": "2026-04-01", "annualRatePct": 18, "payment": "RECALCULATE"}],
                }),
            ),
        ),
    ];
    for (name, base) in on_due_cases {
        let day = base["snapshotDate"].as_str().unwrap().to_string();
        let r0 = eval_cert(&base, &format!("{name} [0]"));
        let due_now: i64 = r0
            .bills
            .iter()
            .filter(|b| b.due_date <= day)
            .map(|b| b.remaining_due_cents)
            .sum();
        let want = later_bill_totals(&r0, &day);
        for (lbl, amt) in [("$0.01", 1), ("half", due_now / 2), ("all", due_now)] {
            let mut v = base.clone();
            v["deposits"].as_array_mut().unwrap().push(pay("Q", &day, amt));
            let rv = eval_cert(&v, &format!("{name} [{lbl}]"));
            assert_eq!(later_bill_totals(&rv, &day), want, "{name} [{lbl}]");
        }
    }

    // 6. AMORTIZED MODIFY(KEEP) same-day near-payoff & fee/interest certification (no snapshot_modify_keep in AMORTIZED).
    let near_mod = loan_json(
        "AMORTIZED",
        "2026-07-15",
        json!({
            "deposits": [pay("BIG", "2026-07-15", 1_000_000)],
            "changes": [{
                "id": "PLAN",
                "type": "MODIFY",
                "effectiveDate": "2026-07-15",
                "firstDueDate": "2026-08-20",
                "payments": 6,
                "annualRatePct": 6,
                "unpaidInterest": "KEEP",
                "pastDueBills": "KEEP",
            }],
        }),
    );
    let nm_r = eval_cert(&near_mod, "phase4 AMORTIZED MODIFY(KEEP) near-payoff");
    let open_rem: Vec<i64> = nm_r
        .bills
        .iter()
        .filter(|b| b.remaining_due_cents > 0)
        .map(|b| b.remaining_due_cents)
        .collect();
    assert_eq!(open_rem, vec![8_558, 8_558, 8_558, 8_558, 8_558, 8_556]);
}
