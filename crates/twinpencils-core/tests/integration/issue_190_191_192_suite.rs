use serde_json::{json, Value};
use twinpencils_core::formal_proofs::verify_servicing_report_invariants;
use twinpencils_core::servicing::{evaluate_servicing_loan, ServicingEvaluationReport, ServicingLoanInput};

const MODELS: [&str; 3] = ["DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE", "AMORTIZED"];

fn pay(id: &str, day: &str, amount_cents: i64) -> Value {
    json!({ "id": id, "effectiveDate": day, "amountCents": amount_cents })
}

fn eval_cert(input: &ServicingLoanInput) -> ServicingEvaluationReport {
    let r = evaluate_servicing_loan(input).expect("evaluate_servicing_loan failed");
    let cert = verify_servicing_report_invariants(input, &r).expect("certify failed");
    assert_eq!(cert.invariants.len(), 7, "must always emit strictly 7 invariants");
    assert_eq!(
        cert.status,
        "CERTIFIED",
        "expected CERTIFIED for {:?} snap={} changes={:?}, got {:?} ({:?})",
        input.billing_model,
        input.snapshot_date,
        input.changes,
        cert.status,
        cert.invariants
            .iter()
            .filter(|i| !i.passed)
            .map(|i| format!("{}: {}", i.id, i.detail))
            .collect::<Vec<_>>()
    );
    r
}

fn loan_json(model: &str, snap: &str, deposits: Vec<Value>, extra: Value) -> ServicingLoanInput {
    let mut v = json!({
        "id": "L",
        "name": "L",
        "startDate": "2026-01-01",
        "snapshotDate": snap,
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "contractPaymentCents": 88_849,
        "billingModel": model,
        "convention": "THIRTY_360",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "deposits": deposits,
    });
    if let Value::Object(map) = extra {
        let obj = v.as_object_mut().unwrap();
        for (k, val) in map {
            obj.insert(k, val);
        }
    }
    serde_json::from_value(v).unwrap()
}

fn plus_days(iso: &str, delta: i64) -> String {
    let parts: Vec<i64> = iso.split('-').map(|s| s.parse().unwrap()).collect();
    let (mut y, mut m, mut d) = (parts[0], parts[1], parts[2]);
    let mut rem = delta;
    while rem > 0 {
        let leap = (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0);
        let dim = match m {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if leap => 29,
            _ => 28,
        };
        if d < dim {
            d += 1;
        } else {
            d = 1;
            m += 1;
            if m > 12 {
                m = 1;
                y += 1;
            }
        }
        rem -= 1;
    }
    format!("{y:04}-{m:02}-{d:02}")
}

#[test]
fn issue_190_mob_refund_after_agreement_hand_vectors_and_tamper() {
    let on_time = [pay("F", "2026-02-01", 88_849), pay("M", "2026-03-01", 88_849)];
    let modify = json!({
        "id": "C",
        "type": "MODIFY",
        "effectiveDate": "2026-03-10",
        "firstDueDate": "2026-04-01",
        "payments": 10
    });

    // Exact hand-checked values on Mar 20 ($8,462.81) and Apr 1 ($8,493.67).
    let mut deps_mar20 = on_time.to_vec();
    deps_mar20.push(json!({
        "id": "X",
        "effectiveDate": "2026-03-01",
        "amountCents": 88_849,
        "refunds": [{ "id": "R1", "effectiveDate": "2026-03-20", "amountCents": 88_849 }]
    }));
    let r20 = eval_cert(&loan_json(
        "MONTHLY_ON_BALANCE",
        "2026-03-20",
        deps_mar20.clone(),
        json!({ "changes": [modify.clone()] }),
    ));
    assert_eq!(r20.summary.payoff_quote_cents, 846_281);

    let r0401 = eval_cert(&loan_json(
        "MONTHLY_ON_BALANCE",
        "2026-04-01",
        deps_mar20.clone(),
        json!({ "changes": [modify.clone()] }),
    ));
    assert_eq!(r0401.summary.payoff_quote_cents, 849_367);

    // Whole-loan interest matches DSI when paid on time ($414.63 vs old $391.67).
    let mut totals = [0i64; 2];
    for (idx, model) in ["MONTHLY_ON_BALANCE", "DAILY_SIMPLE_INTEREST"].iter().enumerate() {
        let mut d = deps_mar20.clone();
        for k in 0..24 {
            let probe = eval_cert(&loan_json(model, "2026-05-01", d.clone(), json!({ "changes": [modify.clone()] })));
            let Some(b) = probe.bills.iter().find(|b| b.remaining_due_cents > 0) else {
                break;
            };
            let due = b.due_date.clone();
            let amt = b.remaining_due_cents;
            d.push(pay(&format!("P{k}"), &due, amt));
            d.sort_by(|a, b| a["effectiveDate"].as_str().cmp(&b["effectiveDate"].as_str()));
            if eval_cert(&loan_json(model, &due, d.clone(), json!({ "changes": [modify.clone()] })))
                .summary
                .payoff_quote_cents
                <= 0
            {
                break;
            }
        }
        let last = d.last().unwrap()["effectiveDate"].as_str().unwrap().to_string();
        let snap = if last.as_str() > "2026-05-01" { last.as_str() } else { "2026-05-01" };
        let fin = eval_cert(&loan_json(model, snap, d, json!({ "changes": [modify.clone()] })));
        assert_eq!(fin.summary.payoff_quote_cents, 0);
        totals[idx] = fin.summary.total_paid_interest_cents;
    }
    assert!((totals[0] - totals[1]).abs() <= 10, "MOB {} vs DSI {}", totals[0], totals[1]);

    // All 9 agreements x 9 refund days x full & partial refunds: payoff jump == refund amount.
    let agreements: Vec<Value> = vec![
        json!([]),
        json!([modify.clone()]),
        json!([{ "id": "C", "type": "MODIFY", "effectiveDate": "2026-03-10", "firstDueDate": "2026-04-01", "payments": 10, "unpaidInterest": "FORGIVE" }]),
        json!([{ "id": "C", "type": "MODIFY", "effectiveDate": "2026-03-10", "firstDueDate": "2026-04-01", "payments": 10, "annualRatePct": 6 }]),
        json!([{ "id": "C", "type": "MODIFY", "effectiveDate": "2026-03-10", "firstDueDate": "2026-04-01", "payments": 10, "setAsideCents": 50_000 }]),
        json!([modify.clone(), { "id": "D", "type": "MODIFY", "effectiveDate": "2026-03-16", "firstDueDate": "2026-04-01", "payments": 10, "annualRatePct": 6 }]),
        json!([{ "id": "C", "type": "MODIFY", "effectiveDate": "2026-03-10", "firstDueDate": "2026-04-15", "payments": 10 }]),
        json!([{ "id": "C", "type": "FREQUENCY", "effectiveDate": "2026-03-10", "paymentFrequency": "MONTHLY", "firstDueDate": "2026-04-15" }]),
        json!([{ "id": "C", "type": "FREQUENCY", "effectiveDate": "2026-03-10", "paymentFrequency": "SEMI_MONTHLY", "firstDueDate": "2026-04-01" }]),
    ];
    let days = [
        "2026-03-11", "2026-03-20", "2026-03-31", "2026-04-01", "2026-04-14",
        "2026-04-20", "2026-05-01", "2026-05-15", "2026-06-20",
    ];
    for chs in &agreements {
        for &day in &days {
            let active_chs: Vec<Value> = chs
                .as_array()
                .unwrap()
                .iter()
                .filter(|c| c["effectiveDate"].as_str().unwrap() <= day)
                .cloned()
                .collect();
            let mut kept_deps = on_time.to_vec();
            kept_deps.push(pay("X", "2026-03-01", 88_849));
            let kept = eval_cert(&loan_json("MONTHLY_ON_BALANCE", day, kept_deps, json!({ "changes": active_chs })));
            for amt in [88_849i64, 30_000i64] {
                let mut rf_deps = on_time.to_vec();
                rf_deps.push(json!({
                    "id": "X",
                    "effectiveDate": "2026-03-01",
                    "amountCents": 88_849,
                    "refunds": [{ "id": "R", "effectiveDate": day, "amountCents": amt }]
                }));
                let given = eval_cert(&loan_json("MONTHLY_ON_BALANCE", day, rf_deps, json!({ "changes": active_chs })));
                let jump = given.summary.payoff_quote_cents - kept.summary.payoff_quote_cents;
                assert!(
                    (jump - amt).abs() <= 2,
                    "MOB refund jump mismatch on {day} amt={amt}: kept={} given={} jump={jump} chs={active_chs:?}",
                    kept.summary.payoff_quote_cents,
                    given.summary.payoff_quote_cents
                );
            }
        }
    }

    // Tamper killer: dropping $22.58 on refund day must fail INV_PAYOFF_CONSERVATION.
    let bad_in = loan_json("MONTHLY_ON_BALANCE", "2026-03-20", deps_mar20, json!({ "changes": [modify] }));
    let mut bad_rep = r20.clone();
    bad_rep.summary.payoff_quote_cents -= 2_258;
    let bad_cert = verify_servicing_report_invariants(&bad_in, &bad_rep).unwrap();
    assert_eq!(bad_cert.status, "INVARIANT_FAILED");
    assert!(bad_cert.invariants.iter().any(|i| i.id == "INV_PAYOFF_CONSERVATION" && !i.passed));
}

#[test]
fn issue_191_later_and_replaced_changes_bal_mods_negative_and_tampers() {
    let paid = vec![pay("F", "2026-02-01", 88_849), pay("M", "2026-03-01", 88_849)];
    let modify = json!({ "id": "C", "effectiveDate": "2026-03-10", "type": "MODIFY", "firstDueDate": "2026-04-01", "payments": 10 });
    let freq = json!({ "id": "C", "effectiveDate": "2026-03-10", "type": "FREQUENCY", "paymentFrequency": "MONTHLY", "firstDueDate": "2026-04-01" });

    for model in MODELS {
        for agreed in [&modify, &freq] {
            // SKIP April 1 -> bill is $0.00 and not late on April 20.
            let r_skip = eval_cert(&loan_json(
                model,
                "2026-04-20",
                paid.clone(),
                json!({ "changes": [agreed, { "id": "S", "effectiveDate": "2026-03-12", "type": "SKIP", "dueDate": "2026-04-01", "interest": "AT_END" }] }),
            ));
            let apr = r_skip.bills.iter().find(|b| b.due_date == "2026-04-01").unwrap();
            assert_eq!(apr.total_due_cents, 0, "{model} post-agreement SKIP must zero April 1");
            assert_eq!(r_skip.summary.total_past_due_cents, 0);

            // Tamper killer 1: non-zero scheduled interest on an active post-agreement SKIP fails INV_BILL_CONSERVATION.
            let skip_in = loan_json(
                model,
                "2026-04-20",
                paid.clone(),
                json!({ "changes": [agreed, { "id": "S", "effectiveDate": "2026-03-12", "type": "SKIP", "dueDate": "2026-04-01", "interest": "AT_END" }] }),
            );
            let mut bad_skip = r_skip.clone();
            if let Some(b) = bad_skip.bills.iter_mut().find(|b| b.due_date == "2026-04-01") {
                b.scheduled_interest_cents = 100;
            }
            let c_bad_skip = verify_servicing_report_invariants(&skip_in, &bad_skip).unwrap();
            assert_eq!(c_bad_skip.status, "INVARIANT_FAILED");
            assert!(c_bad_skip.invariants.iter().any(|i| i.id == "INV_BILL_CONSERVATION" && !i.passed));

            // DUE_DATE moving 2026-04-01 -> 2026-04-11
            let dd_in = loan_json(
                model,
                "2026-03-20",
                paid.clone(),
                json!({ "changes": [agreed, { "id": "D", "effectiveDate": "2026-03-12", "type": "DUE_DATE", "dueDate": "2026-04-01", "newDueDate": "2026-04-11" }] }),
            );
            let r_dd = eval_cert(&dd_in);
            assert!(r_dd.bills.iter().any(|b| b.due_date == "2026-04-11"));
            assert!(r_dd.bills.iter().any(|b| b.due_date == "2026-05-11"));

            // Tamper killer 2: ignoring active post-agreement DUE_DATE fails INV_BILL_CONSERVATION.
            let mut bad_dd = r_dd.clone();
            if let Some(b) = bad_dd.bills.iter_mut().find(|b| b.due_date == "2026-04-11") {
                b.due_date = "2026-04-01".into();
            }
            let c_bad_dd = verify_servicing_report_invariants(&dd_in, &bad_dd).unwrap();
            assert_eq!(c_bad_dd.status, "INVARIANT_FAILED");
            assert!(c_bad_dd.invariants.iter().any(|i| i.id == "INV_BILL_CONSERVATION" && !i.passed));

            // TERM +3 RECALCULATE -> $693.53 across 13 bills.
            let r_term = eval_cert(&loan_json(
                model,
                "2026-03-20",
                paid.clone(),
                json!({ "changes": [agreed, { "id": "T", "effectiveDate": "2026-03-12", "type": "TERM", "addPayments": 3, "payment": "RECALCULATE" }] }),
            ));
            let apr_t = r_term.bills.iter().find(|b| b.due_date == "2026-04-01").unwrap();
            assert_eq!(apr_t.total_due_cents, 69_353, "{model} post-agreement TERM +3");

            // Negative test: DUE_DATE moving newDueDate <= period_start fails closed.
            let neg_in = loan_json(
                model,
                "2026-03-20",
                paid.clone(),
                json!({ "changes": [agreed, { "id": "D", "effectiveDate": "2026-03-12", "type": "DUE_DATE", "dueDate": "2026-04-01", "newDueDate": "2026-03-09" }] }),
            );
            assert!(evaluate_servicing_loan(&neg_in).is_err(), "{model} DUE_DATE before period_start must fail closed");

            // Post-agreement balanceModifications ±$1,000 reach the new bills.
            let mut paid3 = paid.clone();
            paid3.push(pay("A", "2026-04-01", 88_849));
            let (exp_plus, exp_minus) = match model {
                "MONTHLY_ON_BALANCE" => (8_611, 6_611),
                _ => (8_311, 6_911),
            };
            for (amt, exp_i) in [(100_000, exp_plus), (-100_000, exp_minus)] {
                let r_bm = eval_cert(&loan_json(
                    model,
                    "2026-04-20",
                    paid3.clone(),
                    json!({
                        "changes": [agreed],
                        "balanceModifications": [{ "id": "B", "effectiveDate": "2026-04-10", "amountCents": amt }]
                    }),
                ));
                let open: Vec<_> = r_bm.bills.iter().filter(|b| b.due_date.as_str() > "2026-04-20").collect();
                assert_eq!(open[0].scheduled_interest_cents, exp_i, "{model} bm={amt}");
                let open_prin: i64 = open.iter().map(|b| b.scheduled_principal_cents).sum();
                assert_eq!(open_prin, r_bm.summary.remaining_principal_cents, "{model} bm={amt} open principal");
            }
        }
    }
}

#[test]
fn issue_192_waived_month_free_from_day_one_and_tamper() {
    let paid = vec![pay("F", "2026-02-01", 88_849), pay("M", "2026-03-01", 88_849)];
    let skip_w = |agreed: &str, due: &str| {
        json!({ "id": "S", "effectiveDate": agreed, "type": "SKIP", "dueDate": due, "interest": "WAIVED" })
    };

    for model in MODELS {
        // Every day from March 1 to April 1 owes exactly $8,415.14 and certifies.
        for n in 0..=31 {
            let d = plus_days("2026-03-01", n);
            let r = eval_cert(&loan_json(model, &d, paid.clone(), json!({ "changes": [skip_w("2026-02-20", "2026-04-01")] })));
            assert_eq!(r.summary.payoff_quote_cents, 841_514, "{model} waived day {d}");
        }

        // Paying $8,415.14 on March 20 closes the loan cleanly to $0.00.
        let mut paid_off = paid.clone();
        paid_off.push(pay("X", "2026-03-20", 841_514));
        for d in ["2026-03-20", "2026-04-20"] {
            let r = eval_cert(&loan_json(model, d, paid_off.clone(), json!({ "changes": [skip_w("2026-02-20", "2026-04-01")] })));
            assert_eq!(r.summary.payoff_quote_cents, 0, "{model} closed on {d}");
        }

        // MODIFY on March 12 ends the free month: $8,415.14, $8,415.14, $8,437.58, $8,507.71.
        let mod_chs = json!([
            skip_w("2026-02-20", "2026-04-01"),
            { "id": "N", "effectiveDate": "2026-03-12", "type": "MODIFY", "firstDueDate": "2026-04-15", "payments": 10 }
        ]);
        let got_mod: Vec<i64> = ["2026-03-11", "2026-03-12", "2026-03-20", "2026-04-15"]
            .iter()
            .map(|d| eval_cert(&loan_json(model, d, paid.clone(), json!({ "changes": mod_chs.clone() }))).summary.payoff_quote_cents)
            .collect();
        assert_eq!(got_mod, vec![841_514, 841_514, 843_758, 850_771], "{model} MODIFY ends waived month");

        // FREQUENCY on March 12 ends the free month identically across all 3 models (incl. handoff on March 20).
        let freq_chs = json!([
            skip_w("2026-02-20", "2026-04-01"),
            { "id": "N", "effectiveDate": "2026-03-12", "type": "FREQUENCY", "paymentFrequency": "MONTHLY", "firstDueDate": "2026-04-15" }
        ]);
        let got_freq: Vec<i64> = ["2026-03-11", "2026-03-12", "2026-03-20", "2026-04-15"]
            .iter()
            .map(|d| eval_cert(&loan_json(model, d, paid.clone(), json!({ "changes": freq_chs.clone() }))).summary.payoff_quote_cents)
            .collect();
        assert_eq!(got_freq, vec![841_514, 841_514, 843_758, 850_771], "{model} FREQUENCY ends waived month");

        let s20 = eval_cert(&loan_json(model, "2026-03-20", paid.clone(), json!({ "changes": freq_chs.clone() }))).closing_snapshot;
        let hand_freq = loan_json(
            model,
            "2026-04-15",
            vec![],
            json!({
                "startDate": "2026-03-20",
                "opening": s20,
                "principalCents": s20.principal_cents,
                "termMonths": s20.payments_left,
                "contractPaymentCents": s20.regular_payment_cents,
                "changes": []
            }),
        );
        let hf_r = eval_cert(&hand_freq);
        assert_eq!(hf_r.summary.payoff_quote_cents, 850_771, "{model} FREQUENCY waived handoff");

        // Other 3 skip interest rules still charge the month ($8,496.49 on March 31).
        for rule in ["NEXT_PAYMENTS", "NEXT_BILL", "AT_END"] {
            let r = eval_cert(&loan_json(
                model,
                "2026-03-31",
                paid.clone(),
                json!({ "changes": [{ "id": "S", "effectiveDate": "2026-02-20", "type": "SKIP", "dueDate": "2026-04-01", "interest": rule }] }),
            ));
            assert_eq!(r.summary.payoff_quote_cents, 849_649, "{model} {rule}");
        }
    }

    // Tamper killer: charging $81.35 stub on March 31 inside a waived month fails INV_PAYOFF_CONSERVATION.
    for model in ["MONTHLY_ON_BALANCE", "AMORTIZED"] {
        let inp = loan_json(model, "2026-03-31", paid.clone(), json!({ "changes": [skip_w("2026-02-20", "2026-04-01")] }));
        let mut bad = eval_cert(&inp);
        bad.summary.payoff_quote_cents += 8_135;
        bad.summary.accrued_interest_to_snapshot_cents += 8_135;
        let cert = verify_servicing_report_invariants(&inp, &bad).unwrap();
        assert_eq!(cert.status, "INVARIANT_FAILED", "{model} waived stub tamper must fail closed");
        assert!(cert.invariants.iter().any(|i| i.id == "INV_PAYOFF_CONSERVATION" && !i.passed));
    }
}
