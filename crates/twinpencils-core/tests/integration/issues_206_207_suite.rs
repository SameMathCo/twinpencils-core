//! Regression & adversarial test suite for GitHub Issues #206 and #207:
//! - #206: One-off `dueDateOverrides` moves only that bill; `closingSnapshot.dueDay`,
//!   subsequent periods, `TERM` / `SKIP extendTerm`, and post-maturity keep the loan's own due day.
//! - #207: `SEMI_MONTHLY` `MONTHLY_ON_BALANCE` (`BY_DAYS`) `DUE_DATE` shifts never retroactively
//!   alter bills due before the change (tracked via exact per-bill `period_sm_pairs`).

use serde_json::{json, Value};
use twinpencils_core::formal_proofs::certify_servicing_loan;
use twinpencils_core::servicing::{evaluate_servicing_loan, ServicingLoanInput};

const MODELS: [&str; 3] = ["DAILY_SIMPLE_INTEREST", "AMORTIZED", "MONTHLY_ON_BALANCE"];
const ALL_CONVS: [&str; 7] = [
    "THIRTY_360",
    "THIRTY_360_US",
    "ACTUAL_365",
    "ACTUAL_360",
    "ACTUAL_ACTUAL",
    "ACTUAL_ACTUAL_ICMA",
    "THIRTY_ACTUAL",
];

fn on_day(loan: &Value, day: &str) -> ServicingLoanInput {
    let mut v = loan.clone();
    v["snapshotDate"] = json!(day);
    for key in [
        "deposits",
        "changes",
        "interestAdjustments",
        "fees",
        "balanceModifications",
    ] {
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

fn hand_over(loan: &Value, day: &str) -> Value {
    let rep = evaluate_servicing_loan(&on_day(loan, day)).expect("eval for handoff");
    let done = rep
        .bills
        .iter()
        .filter(|b| b.due_date.as_str() <= day)
        .count() as u32;
    let snap = serde_json::to_value(&rep.closing_snapshot).expect("serialize closingSnapshot");
    let mut next = loan.clone();
    let obj = next.as_object_mut().unwrap();
    obj.remove("dueDateOverrides");
    obj.remove("interestOnlyPeriods");
    obj.insert("startDate".into(), json!(day));
    obj.insert("opening".into(), snap.clone());
    obj.insert("principalCents".into(), snap["principalCents"].clone());
    obj.insert("termMonths".into(), snap["paymentsLeft"].clone());
    obj.insert(
        "contractPaymentCents".into(),
        snap["regularPaymentCents"].clone(),
    );
    if let Some(ovs) = loan.get("dueDateOverrides").and_then(Value::as_array) {
        let kept: Vec<Value> = ovs
            .iter()
            .filter_map(|ov| {
                let p = ov["period"].as_u64()? as u32;
                (p > done).then(|| json!({"period": p - done, "dueDate": ov["dueDate"].clone()}))
            })
            .collect();
        if !kept.is_empty() {
            obj.insert("dueDateOverrides".into(), Value::Array(kept));
        }
    }
    for key in [
        "deposits",
        "changes",
        "interestAdjustments",
        "fees",
        "balanceModifications",
    ] {
        if let Some(arr) = obj.get_mut(key).and_then(Value::as_array_mut) {
            arr.retain(|e| {
                e.get("effectiveDate")
                    .and_then(Value::as_str)
                    .is_some_and(|ed| ed > day)
            });
        }
    }
    next
}

fn pay_first_n_on_time(loan: &Value, n: usize) -> Value {
    let mut l = loan.clone();
    l["deposits"] = json!([]);
    let start = l["startDate"].as_str().unwrap().to_string();
    let due_dates: Vec<String> = evaluate_servicing_loan(&on_day(&l, &start))
        .unwrap()
        .bills
        .into_iter()
        .take(n)
        .map(|b| b.due_date)
        .collect();
    for dd in due_dates {
        let asks = evaluate_servicing_loan(&on_day(&l, &dd))
            .unwrap()
            .bills
            .into_iter()
            .find(|b| b.due_date == dd)
            .unwrap()
            .remaining_due_cents;
        if asks > 0 {
            l["deposits"].as_array_mut().unwrap().push(json!({
                "id": dd,
                "effectiveDate": dd,
                "amountCents": asks,
            }));
        }
    }
    l
}

fn dates_from(loan: &Value, day: &str, from: &str, n: usize) -> Vec<String> {
    evaluate_servicing_loan(&on_day(loan, day))
        .unwrap()
        .bills
        .into_iter()
        .map(|b| b.due_date)
        .filter(|d| d.as_str() >= from)
        .take(n)
        .collect()
}

#[test]
fn issue_206_single_final_and_consecutive_overrides_preserve_own_due_day() {
    for model in MODELS {
        for conv in ["THIRTY_360", "ACTUAL_365"] {
            let mut base = json!({
                "id": "L206",
                "name": "L206",
                "startDate": "2026-09-15",
                "principalCents": 1_000_000,
                "annualRatePct": 12.0,
                "termMonths": 12,
                "dueDay": 15,
                "billingModel": model,
                "convention": conv,
                "roundingMode": "ROUND_HALF_UP",
                "allocationStrategy": "FIFO",
                "dueDateOverrides": [{"period": 4, "dueDate": "2027-01-20"}],
                "deposits": [],
            });
            if model == "MONTHLY_ON_BALANCE" {
                base["partialMonths"] = json!("BY_DAYS");
            }
            let loan = pay_first_n_on_time(&base, 8);
            assert_eq!(
                dates_from(&loan, "2026-12-15", "2027-01-01", 4),
                vec!["2027-01-20", "2027-02-15", "2027-03-15", "2027-04-15"]
            );
            for ho_day in ["2026-12-15", "2027-01-25"] {
                let next = hand_over(&loan, ho_day);
                assert_eq!(
                    next["opening"]["dueDay"],
                    json!(15),
                    "{model} {conv} handoff {ho_day}"
                );
                let expected = if ho_day == "2026-12-15" {
                    vec!["2027-01-20", "2027-02-15", "2027-03-15", "2027-04-15"]
                } else {
                    vec!["2027-02-15", "2027-03-15", "2027-04-15", "2027-05-15"]
                };
                assert_eq!(dates_from(&next, ho_day, ho_day, 4), expected);
                for check in ["2027-02-15", "2027-03-15"] {
                    let a = evaluate_servicing_loan(&on_day(&next, check))
                        .unwrap()
                        .summary
                        .payoff_quote_cents;
                    let b = evaluate_servicing_loan(&on_day(&loan, check))
                        .unwrap()
                        .summary
                        .payoff_quote_cents;
                    assert_eq!(a, b, "{model} {conv} ho={ho_day} check={check}: {a} vs {b}");
                }
            }
            let mut longer = loan.clone();
            longer["changes"] = json!([
                {"type": "TERM", "id": "t", "effectiveDate": "2027-03-01", "addPayments": 2, "payment": "RECALCULATE"}
            ]);
            assert_eq!(
                dates_from(&longer, "2027-03-02", "2027-09-01", 9),
                vec!["2027-09-15", "2027-10-15", "2027-11-15"]
            );
            let mut skipped = loan.clone();
            skipped["changes"] = json!([
                {"type": "SKIP", "id": "s", "effectiveDate": "2027-03-01", "dueDate": "2027-03-15", "interest": "NEXT_PAYMENTS", "extendTerm": true}
            ]);
            assert_eq!(
                dates_from(&skipped, "2027-03-02", "2027-09-01", 9),
                vec!["2027-09-15", "2027-10-15"]
            );

            // Edge Case 206-A: ONLY final bill overridden -> TERM / SKIP / closingSnapshot.dueDay keep 15th
            let mut final_ov = base.clone();
            final_ov["dueDateOverrides"] = json!([{"period": 12, "dueDate": "2027-09-20"}]);
            let final_paid = pay_first_n_on_time(&final_ov, 8);
            let snap_11 = evaluate_servicing_loan(&on_day(&final_paid, "2027-08-15")).unwrap();
            assert_eq!(snap_11.closing_snapshot.due_day, Some(15), "{model} {conv} final-only dueDay");
            let mut final_term = final_paid.clone();
            final_term["changes"] = json!([
                {"type": "TERM", "id": "t2", "effectiveDate": "2027-03-01", "addPayments": 2, "payment": "RECALCULATE"}
            ]);
            assert_eq!(
                dates_from(&final_term, "2027-03-02", "2027-09-01", 9),
                vec!["2027-09-20", "2027-10-15", "2027-11-15"]
            );
            let mut final_skip = final_paid.clone();
            final_skip["changes"] = json!([
                {"type": "SKIP", "id": "s2", "effectiveDate": "2027-03-01", "dueDate": "2027-03-15", "interest": "NEXT_PAYMENTS", "extendTerm": true}
            ]);
            assert_eq!(
                dates_from(&final_skip, "2027-03-02", "2027-09-01", 9),
                vec!["2027-09-20", "2027-10-15"]
            );

            // Edge Case 206-B: Two consecutive overrides before non-overridden bills keep dueDay == 15
            let mut consec = base.clone();
            consec["dueDateOverrides"] = json!([
                {"period": 4, "dueDate": "2027-01-20"},
                {"period": 5, "dueDate": "2027-02-20"},
            ]);
            let consec_paid = pay_first_n_on_time(&consec, 8);
            let consec_ho = hand_over(&consec_paid, "2026-12-15");
            assert_eq!(consec_ho["opening"]["dueDay"], json!(15), "{model} {conv} consec dueDay");
            assert_eq!(
                dates_from(&consec_ho, "2026-12-15", "2027-01-01", 4),
                vec!["2027-01-20", "2027-02-20", "2027-03-15", "2027-04-15"]
            );
            let cert_c = certify_servicing_loan(&on_day(&consec_ho, "2027-03-15")).unwrap();
            assert_eq!(cert_c.status, "CERTIFIED", "{model} {conv} consec cert: {:?}", cert_c.invariants);
            assert_eq!(cert_c.invariants.len(), 7);
        }
    }
}

#[test]
fn issue_206_io_year_grid_and_final_override_post_maturity() {
    for model in MODELS {
        for conv in ["THIRTY_360", "ACTUAL_ACTUAL_ICMA"] {
            for (due_day, period, due_date, after) in [
                (31, 3, "2026-12-20", "2027-02-01"),
                (31, 4, "2027-01-28", "2027-03-01"),
                (15, 4, "2027-01-20", "2027-02-16"),
                (15, 5, "2027-02-28", "2027-03-16"),
            ] {
                let mut loan = json!({
                    "id": "IO206",
                    "name": "IO206",
                    "startDate": "2026-09-15",
                    "principalCents": 1_000_000,
                    "annualRatePct": 12.0,
                    "termMonths": 36,
                    "interestOnlyPeriods": 30,
                    "dueDay": due_day,
                    "billingModel": model,
                    "convention": conv,
                    "roundingMode": "ROUND_HALF_UP",
                    "allocationStrategy": "FIFO",
                    "dueDateOverrides": [{"period": period, "dueDate": due_date}],
                    "deposits": [],
                });
                if due_day == 31 {
                    loan["firstDueDate"] = json!("2026-10-31");
                }
                if model == "MONTHLY_ON_BALANCE" {
                    loan["partialMonths"] = json!("BY_DAYS");
                }
                let rep = evaluate_servicing_loan(&on_day(&loan, "2027-09-15")).unwrap();
                for b in rep
                    .bills
                    .iter()
                    .filter(|b| b.due_date.as_str() >= after && b.due_date.as_str() <= "2027-09-15")
                {
                    assert_eq!(
                        b.scheduled_interest_cents, 10_000,
                        "{model} {conv} dd={due_day} ov=({period},{due_date}) bill {}",
                        b.due_date
                    );
                }
                assert_eq!(
                    rep.summary.payoff_quote_cents - 1_000_000,
                    120_000,
                    "{model} {conv} dd={due_day} ov=({period},{due_date})"
                );
                let cert = certify_servicing_loan(&on_day(&loan, "2027-09-15")).unwrap();
                assert_eq!(cert.status, "CERTIFIED", "{model} {conv}: {:?}", cert.invariants);
                assert_eq!(cert.invariants.len(), 7);
            }

            // Final-bill-only override on a 12-payment IO loan still accrues post-maturity on own dueDay 31
            let mut pm = json!({
                "id": "IO206PM",
                "name": "IO206PM",
                "startDate": "2026-09-30",
                "principalCents": 1_000_000,
                "annualRatePct": 12.0,
                "termMonths": 3,
                "interestOnlyPeriods": 2,
                "dueDay": 31,
                "firstDueDate": "2026-10-31",
                "billingModel": model,
                "convention": conv,
                "roundingMode": "ROUND_HALF_UP",
                "allocationStrategy": "FIFO",
                "dueDateOverrides": [{"period": 3, "dueDate": "2026-12-20"}],
                "deposits": [],
            });
            if model == "MONTHLY_ON_BALANCE" {
                pm["partialMonths"] = json!("BY_DAYS");
            }
            let rep_pm = evaluate_servicing_loan(&on_day(&pm, "2027-09-30")).unwrap();
            assert_eq!(
                rep_pm.summary.payoff_quote_cents - 1_000_000,
                120_000,
                "post-maturity final-only override {model} {conv}"
            );
            let cert_pm = certify_servicing_loan(&on_day(&pm, "2027-09-30")).unwrap();
            assert_eq!(cert_pm.status, "CERTIFIED", "{model} {conv}: {:?}", cert_pm.invariants);
            assert_eq!(cert_pm.invariants.len(), 7);
        }
    }
}

#[test]
fn issue_207_all_conventions_adversarial_chain_and_one_day_shift_handoff() {
    let paid_summary = |loan: &Value, day: &str| -> (Vec<(String, i64)>, i64) {
        let rep = evaluate_servicing_loan(&on_day(loan, day)).unwrap();
        let bills = rep
            .bills
            .iter()
            .take(4)
            .map(|b| (b.due_date.clone(), b.scheduled_interest_cents))
            .collect();
        (bills, rep.summary.remaining_principal_cents)
    };

    // 1. All 7 day counts: DUE_DATE move on 2026-08-20 leaves 4 paid bills & remaining principal identical
    for conv in ALL_CONVS {
        let base = json!({
            "id": "L207",
            "name": "L207",
            "startDate": "2026-06-15",
            "principalCents": 1_000_000,
            "annualRatePct": 12.0,
            "termMonths": 24,
            "paymentFrequency": "SEMI_MONTHLY",
            "dueDays": [1, 15],
            "billingModel": "MONTHLY_ON_BALANCE",
            "partialMonths": "BY_DAYS",
            "convention": conv,
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "deposits": [],
        });
        let loan = pay_first_n_on_time(&base, 4);
        let before = paid_summary(&loan, "2026-08-20");
        let mut moved = loan.clone();
        moved["changes"] = json!([
            {"type": "DUE_DATE", "id": "c1", "effectiveDate": "2026-08-20", "dueDate": "2026-09-01", "newDueDate": "2026-09-03"}
        ]);
        let after = paid_summary(&moved, "2026-08-20");
        assert_eq!(after, before, "{conv}: DUE_DATE altered paid bills!");
        let cert = certify_servicing_loan(&on_day(&moved, "2026-08-20")).unwrap();
        assert_eq!(cert.status, "CERTIFIED", "{conv}: {:?}", cert.invariants);
        assert_eq!(cert.invariants.len(), 7);
    }

    // 2. Adversarial counterexample (breaks any-old-pair hacks):
    //    [1,15] -> [5,20] -> [15,30] -> [1,16], moving 2026-09-30 -> 2026-10-01.
    //    The transition bill 2026-09-15 -> 2026-10-01 (16 days in 30/360) must be billed BY_DAYS, NOT 1/24 whole!
    let adv_base = json!({
        "id": "L207ADV",
        "name": "L207ADV",
        "startDate": "2026-06-15",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 24,
        "paymentFrequency": "SEMI_MONTHLY",
        "dueDays": [1, 15],
        "billingModel": "MONTHLY_ON_BALANCE",
        "partialMonths": "BY_DAYS",
        "convention": "THIRTY_360",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "deposits": [],
        "changes": [
            {"type": "DUE_DATE", "id": "m1", "effectiveDate": "2026-07-02", "dueDate": "2026-07-15", "newDueDate": "2026-07-20"},
            {"type": "DUE_DATE", "id": "m2", "effectiveDate": "2026-08-06", "dueDate": "2026-08-20", "newDueDate": "2026-08-30"},
            {"type": "DUE_DATE", "id": "m3", "effectiveDate": "2026-09-16", "dueDate": "2026-09-30", "newDueDate": "2026-10-01"},
        ],
    });
    let mut adv_paid = adv_base.clone();
    adv_paid["deposits"] = json!([]);
    for dd in ["2026-07-01", "2026-07-20", "2026-08-05", "2026-08-30", "2026-09-15"] {
        let asks = evaluate_servicing_loan(&on_day(&adv_paid, dd))
            .unwrap()
            .bills
            .into_iter()
            .find(|b| b.due_date == dd)
            .unwrap()
            .remaining_due_cents;
        adv_paid["deposits"].as_array_mut().unwrap().push(json!({
            "id": dd,
            "effectiveDate": dd,
            "amountCents": asks,
        }));
    }
    let adv_rep = evaluate_servicing_loan(&on_day(&adv_paid, "2026-09-16")).unwrap();
    let trans = adv_rep.bills.iter().find(|b| b.due_date == "2026-10-01").unwrap();
    // 16 days at 12%/360 vs 15 days (1/24): must equal round(bal * 12% * 16 / 360)
    let expected_16d = ((trans.opening_balance_cents as i128) * 12 * 16 + 18000) / 36000;
    assert_eq!(
        trans.scheduled_interest_cents as i128, expected_16d,
        "transition bill 2026-09-15 -> 2026-10-01 must use 16 days, not ancient [1,15] whole half!"
    );
    let cert_adv = certify_servicing_loan(&on_day(&adv_paid, "2026-09-16")).unwrap();
    assert_eq!(cert_adv.status, "CERTIFIED", "adv cert: {:?}", cert_adv.invariants);
    assert_eq!(cert_adv.invariants.len(), 7);

    // 3. 1-day shift [1,15] -> [1,16] moving 2026-09-15 -> 2026-09-16, handed over on 2026-09-05
    let shift_base = json!({
        "id": "L207HO",
        "name": "L207HO",
        "startDate": "2026-06-15",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 24,
        "paymentFrequency": "SEMI_MONTHLY",
        "dueDays": [1, 15],
        "billingModel": "MONTHLY_ON_BALANCE",
        "partialMonths": "BY_DAYS",
        "convention": "THIRTY_360",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "deposits": [],
    });
    let mut shift_paid = pay_first_n_on_time(&shift_base, 5);
    shift_paid["changes"] = json!([
        {"type": "DUE_DATE", "id": "s1", "effectiveDate": "2026-09-02", "dueDate": "2026-09-15", "newDueDate": "2026-09-16"}
    ]);
    let whole_0905 = evaluate_servicing_loan(&on_day(&shift_paid, "2026-09-05")).unwrap();
    assert!(
        whole_0905.closing_snapshot.current_period_forced_by_days,
        "1-day SEMI_MONTHLY shift transition period must set currentPeriodForcedByDays"
    );
    let shift_ho = hand_over(&shift_paid, "2026-09-05");
    for check_d in ["2026-09-16", "2026-10-01"] {
        let w = evaluate_servicing_loan(&on_day(&shift_paid, check_d)).unwrap();
        let s = evaluate_servicing_loan(&on_day(&shift_ho, check_d)).unwrap();
        assert_eq!(
            s.summary.payoff_quote_cents, w.summary.payoff_quote_cents,
            "1-day shift handoff drift on {check_d}: {} vs {}",
            s.summary.payoff_quote_cents, w.summary.payoff_quote_cents
        );
        let c = certify_servicing_loan(&on_day(&shift_ho, check_d)).unwrap();
        assert_eq!(c.status, "CERTIFIED", "1-day shift cert on {check_d}: {:?}", c.invariants);
        assert_eq!(c.invariants.len(), 7);
    }
}

#[test]
fn no_retroactive_paid_bill_mutation_sweep() {
    let freqs = [
        ("MONTHLY", None),
        ("SEMI_MONTHLY", Some(json!([1, 15]))),
        ("BI_WEEKLY", None),
        ("WEEKLY", None),
    ];
    for model in MODELS {
        for (freq, due_days) in &freqs {
            for pm in ["WHOLE", "BY_DAYS"] {
                if model != "MONTHLY_ON_BALANCE" && pm == "BY_DAYS" {
                    continue;
                }
                let mut base = json!({
                    "id": "NORETRO",
                    "name": "NORETRO",
                    "startDate": "2026-06-15",
                    "principalCents": 1_000_000,
                    "annualRatePct": 12.0,
                    "termMonths": 24,
                    "paymentFrequency": *freq,
                    "billingModel": model,
                    "convention": "ACTUAL_365",
                    "roundingMode": "ROUND_HALF_UP",
                    "allocationStrategy": "FIFO",
                    "deposits": [],
                });
                if let Some(dd) = due_days {
                    base["dueDays"] = dd.clone();
                }
                if model == "MONTHLY_ON_BALANCE" {
                    base["partialMonths"] = json!(pm);
                }
                let loan = pay_first_n_on_time(&base, 3);
                let d3 = evaluate_servicing_loan(&on_day(&loan, "2026-06-15"))
                    .unwrap()
                    .bills[2]
                    .due_date
                    .clone();
                let d4 = evaluate_servicing_loan(&on_day(&loan, "2026-06-15"))
                    .unwrap()
                    .bills[3]
                    .due_date
                    .clone();
                let d5 = evaluate_servicing_loan(&on_day(&loan, "2026-06-15"))
                    .unwrap()
                    .bills[4]
                    .due_date
                    .clone();
                let eff = chrono_plus_days(&d3, 2);
                let new_due = chrono_plus_days(&d4, 3);
                let before: Vec<_> = evaluate_servicing_loan(&on_day(&loan, &eff))
                    .unwrap()
                    .bills
                    .into_iter()
                    .filter(|b| b.due_date.as_str() < eff.as_str())
                    .map(|b| (b.due_date, b.scheduled_interest_cents, b.scheduled_principal_cents, b.total_due_cents))
                    .collect();
                let changes = [
                    json!({"type": "DUE_DATE", "id": "c", "effectiveDate": eff, "dueDate": d4, "newDueDate": new_due}),
                    json!({"type": "SKIP", "id": "c", "effectiveDate": eff, "dueDate": d4, "interest": "NEXT_PAYMENTS", "extendTerm": true}),
                    json!({"type": "TERM", "id": "c", "effectiveDate": eff, "addPayments": 2, "payment": "RECALCULATE"}),
                    json!({"type": "RATE", "id": "c", "effectiveDate": eff, "annualRatePct": 9.0, "payment": "RECALCULATE"}),
                    json!({"type": "PAYMENT", "id": "c", "effectiveDate": eff, "paymentCents": 50_000, "firstDueDate": d4}),
                    json!({"type": "MODIFY", "id": "c", "effectiveDate": eff, "firstDueDate": d5, "payments": 20}),
                    json!({"type": "FREQUENCY", "id": "c", "effectiveDate": eff, "paymentFrequency": if *freq == "MONTHLY" { "SEMI_MONTHLY" } else { "MONTHLY" }, "firstDueDate": d5}),
                    json!({"type": "FORGIVE", "id": "c", "effectiveDate": eff, "principalCents": 50_000}),
                ];
                for ch in changes {
                    let mut changed = loan.clone();
                    changed["changes"] = json!([ch]);
                    let kind = changed["changes"][0]["type"].as_str().unwrap().to_string();
                    let after: Vec<_> = evaluate_servicing_loan(&on_day(&changed, &eff))
                        .unwrap()
                        .bills
                        .into_iter()
                        .filter(|b| b.due_date.as_str() < eff.as_str())
                        .map(|b| (b.due_date, b.scheduled_interest_cents, b.scheduled_principal_cents, b.total_due_cents))
                        .collect();
                    assert_eq!(
                        after, before,
                        "retroactive mutation: {model} {freq} {pm} change={kind} eff={eff}"
                    );
                }
            }
        }
    }
}

fn chrono_plus_days(iso: &str, days: i64) -> String {
    twinpencils_core::date::Ymd::parse(iso)
        .unwrap()
        .add_days(days)
        .to_iso()
}
