//! Regression, adversarial, and tamper-killer suite for Issues #170, #171, #172, #174, #175, #179,
//! PR #173 review items, and the 8 Family 3 property-scale root causes fixed for v0.15.0.

use serde_json::{json, Value};
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::servicing::{evaluate_servicing_loan, ServicingLoanInput};

const DAILY: &str = "DAILY_SIMPLE_INTEREST";
const MONTHLY: &str = "MONTHLY_ON_BALANCE";
const AMORTIZED: &str = "AMORTIZED";
const MODELS: [&str; 3] = [DAILY, MONTHLY, AMORTIZED];

fn base_loan(model: &str, snapshot: &str, deposits: Vec<Value>, more: Value) -> ServicingLoanInput {
    let mut v = json!({
        "id": "L",
        "name": "L",
        "startDate": "2026-01-01",
        "snapshotDate": snapshot,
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
    if let Some(obj) = more.as_object() {
        for (k, val) in obj {
            v[k] = val.clone();
        }
    }
    serde_json::from_value(v).unwrap()
}

fn eval_cert(input: &ServicingLoanInput) -> twinpencils_core::servicing::ServicingEvaluationReport {
    let rep = evaluate_servicing_loan(input).expect("eval ok");
    let cert = certify_servicing_loan(input).expect("cert ok");
    assert_eq!(
        cert.status,
        "CERTIFIED",
        "cert failed for {} ({:?}): {:?}",
        input.id,
        input.billing_model,
        cert.invariants.iter().filter(|i| !i.passed).collect::<Vec<_>>()
    );
    rep
}

#[test]
fn issue_170_modify_and_frequency_mid_month_all_models_and_monotonicity() {
    let paid = vec![
        json!({"id": "feb", "effectiveDate": "2026-02-01", "amountCents": 88_849}),
        json!({"id": "mar", "effectiveDate": "2026-03-01", "amountCents": 88_849}),
    ];
    let expected: [(&str, [i64; 4]); 3] = [
        ("KEEP", [843_758, 844_039, 849_649, 849_929]),
        ("ADD_TO_PRINCIPAL", [843_758, 844_039, 849_666, 849_947]),
        ("FORGIVE", [843_758, 841_514, 847_124, 847_405]),
    ];
    let days = ["2026-03-09", "2026-03-10", "2026-03-31", "2026-04-01"];
    for model in MODELS {
        for (rule, right) in &expected {
            for (d, exp) in days.iter().zip(right.iter()) {
                let inp = base_loan(
                    model,
                    d,
                    paid.clone(),
                    json!({"changes": [{"type": "MODIFY", "id": "M", "effectiveDate": "2026-03-10", "firstDueDate": "2026-04-01", "payments": 10, "unpaidInterest": rule}]}),
                );
                let po = eval_cert(&inp).summary.payoff_quote_cents;
                assert!((po - exp).abs() <= 2, "{} {} {}: got {} vs {}", model, rule, d, po, exp);
            }
        }
        // Monotonicity day-by-day across MODIFY
        let mut prev = 0i64;
        for day_num in 2..=31 {
            let d = format!("2026-03-{:02}", day_num);
            let inp = base_loan(
                model,
                &d,
                paid.clone(),
                json!({"changes": [{"type": "MODIFY", "id": "M", "effectiveDate": "2026-03-10", "firstDueDate": "2026-04-01", "payments": 10, "unpaidInterest": "KEEP"}]}),
            );
            let cur = eval_cert(&inp).summary.payoff_quote_cents;
            assert!(cur >= prev, "{} payoff fell {} -> {} on {}", model, prev, cur, d);
            prev = cur;
        }
        // FREQUENCY BI_WEEKLY keeps full March month interest
        let f_inp = base_loan(
            model,
            "2026-03-15",
            paid.clone(),
            json!({"changes": [{"type": "FREQUENCY", "id": "F", "effectiveDate": "2026-03-10", "paymentFrequency": "BI_WEEKLY", "firstDueDate": "2026-04-01"}]}),
        );
        let f_rep = eval_cert(&f_inp);
        let apr_int = f_rep.bills.iter().find(|b| b.due_date == "2026-04-01").unwrap().scheduled_interest_cents;
        assert!((apr_int - 8_415).abs() <= 2, "{} April int {} != 8415", model, apr_int);
    }

    // MOB mid-month MODIFY + mid-month handoff between MODIFY (2026-03-10) and firstDueDate (2026-04-01)
    let mob_full_inp = base_loan(
        MONTHLY,
        "2026-05-20",
        paid.clone(),
        json!({"changes": [{"type": "MODIFY", "id": "M", "effectiveDate": "2026-03-10", "firstDueDate": "2026-04-01", "payments": 10, "unpaidInterest": "KEEP"}]}),
    );
    let mob_full = eval_cert(&mob_full_inp);
    let mob_mid_inp = base_loan(
        MONTHLY,
        "2026-03-20",
        paid,
        json!({"changes": [{"type": "MODIFY", "id": "M", "effectiveDate": "2026-03-10", "firstDueDate": "2026-04-01", "payments": 10, "unpaidInterest": "KEEP"}]}),
    );
    let mob_mid = eval_cert(&mob_mid_inp);
    assert_eq!(
        mob_mid.closing_snapshot.current_period_split_date.as_deref(),
        Some("2026-03-10"),
        "MOB closingSnapshot must preserve forced by-days split date after mid-month MODIFY"
    );
    assert_eq!(
        mob_mid.closing_snapshot.current_period_pre_split_interest_cents,
        Some(0),
        "MOB closingSnapshot must emit pre-split interest 0 after mid-month MODIFY"
    );
    let handed: ServicingLoanInput = serde_json::from_value(json!({
        "id": "L",
        "name": "L",
        "startDate": "2026-03-20",
        "snapshotDate": "2026-05-20",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": MONTHLY,
        "convention": "THIRTY_360",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "opening": mob_mid.closing_snapshot,
        "deposits": [],
    }))
    .unwrap();
    let mob_handed = eval_cert(&handed);
    assert_eq!(mob_handed.summary.payoff_quote_cents, mob_full.summary.payoff_quote_cents);
    assert_eq!(mob_handed.summary.remaining_principal_cents, mob_full.summary.remaining_principal_cents);
    assert_eq!(mob_handed.summary.projected_payoff_date, mob_full.summary.projected_payoff_date);
    assert_eq!(mob_handed.summary.projected_final_payment_cents, mob_full.summary.projected_final_payment_cents);
}

#[test]
fn issue_171_change_before_refund_all_models() {
    let deps = vec![
        json!({"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_849}),
        json!({"id": "P2", "effectiveDate": "2026-03-01", "amountCents": 88_849}),
        json!({"id": "P3", "effectiveDate": "2026-03-01", "amountCents": 88_849, "refunds": [{"id": "R", "effectiveDate": "2026-03-20", "amountCents": 88_849}]}),
    ];
    let f_prin = base_loan(DAILY, "2026-03-31", deps.clone(), json!({"changes": [{"type": "FORGIVE", "id": "C", "effectiveDate": "2026-03-10", "principalCents": 50_000}]}));
    let r = eval_cert(&f_prin);
    assert!((r.summary.remaining_principal_cents - 791_514).abs() <= 2);
    assert!((r.summary.payoff_quote_cents - 798_752).abs() <= 2);

    let f_int = base_loan(DAILY, "2026-03-31", deps.clone(), json!({"changes": [{"type": "FORGIVE", "id": "C", "effectiveDate": "2026-03-10", "interestCents": 1_000}]}));
    assert!((eval_cert(&f_int).summary.payoff_quote_cents - 848_086).abs() <= 2);

    let a_int = base_loan(DAILY, "2026-03-31", deps.clone(), json!({"changes": [{"type": "ADD_TO_PRINCIPAL", "id": "C", "effectiveDate": "2026-03-10", "interestCents": "ALL"}]}));
    assert!((eval_cert(&a_int).summary.remaining_principal_cents - 843_772).abs() <= 2);

    for m in MODELS {
        let all = base_loan(m, "2026-03-31", deps.clone(), json!({"changes": [{"type": "FORGIVE", "id": "C", "effectiveDate": "2026-03-10", "forgiveRemaining": true}]}));
        assert_eq!(eval_cert(&all).summary.payoff_quote_cents, 0, "{} forgiveRemaining", m);
    }
    for m in [DAILY, MONTHLY] {
        let sa = base_loan(m, "2026-03-31", deps.clone(), json!({"changes": [{"type": "SET_ASIDE", "id": "C", "effectiveDate": "2026-03-10", "principalCents": 100_000}]}));
        let sr = eval_cert(&sa);
        assert!((sr.summary.remaining_principal_cents - 741_514).abs() <= 2);
        assert!((sr.summary.payoff_quote_cents - 848_420).abs() <= 2);
    }
}

#[test]
fn issue_172_extra_money_after_interest_credit_all_models() {
    let paid = vec![
        json!({"id": "feb", "effectiveDate": "2026-02-01", "amountCents": 88_849}),
        json!({"id": "mar", "effectiveDate": "2026-03-01", "amountCents": 88_849}),
    ];
    let mut with_dollar = paid.clone();
    with_dollar.push(json!({"id": "X", "effectiveDate": "2026-03-15", "amountCents": 100}));
    for model in MODELS {
        let wo = base_loan(model, "2026-03-15", paid.clone(), json!({"interestAdjustments": [{"id": "A", "effectiveDate": "2026-03-10", "amountCents": -15_000}]}));
        let wi = base_loan(model, "2026-03-15", with_dollar.clone(), json!({"interestAdjustments": [{"id": "A", "effectiveDate": "2026-03-10", "amountCents": -15_000}]}));
        let po_wo = eval_cert(&wo).summary.payoff_quote_cents;
        let po_wi = eval_cert(&wi).summary.payoff_quote_cents;
        assert!((po_wo - 830_441).abs() <= 2, "{} without $1: {}", model, po_wo);
        assert!((po_wi - 830_341).abs() <= 2, "{} with $1: {}", model, po_wi);
        assert!(po_wi < po_wo, "{} paying $1 raised payoff!", model);

        let wo_tp = base_loan(model, "2026-03-15", paid.clone(), json!({"interestAdjustmentCreditToPrincipal": true, "interestAdjustments": [{"id": "A", "effectiveDate": "2026-03-10", "amountCents": -15_000}]}));
        let wi_tp = base_loan(model, "2026-03-15", with_dollar.clone(), json!({"interestAdjustmentCreditToPrincipal": true, "interestAdjustments": [{"id": "A", "effectiveDate": "2026-03-10", "amountCents": -15_000}]}));
        assert!((eval_cert(&wo_tp).summary.payoff_quote_cents - 100 - eval_cert(&wi_tp).summary.payoff_quote_cents).abs() <= 2);
    }
}

#[test]
fn issue_174_future_modify_does_not_leak_before_effective_date() {
    let paid = vec![
        json!({"id": "feb", "effectiveDate": "2026-02-01", "amountCents": 88_849}),
        json!({"id": "mar", "effectiveDate": "2026-03-01", "amountCents": 88_849}),
    ];
    let chg = json!([{"type": "MODIFY", "id": "new", "effectiveDate": "2026-04-10", "firstDueDate": "2026-05-01", "annualRatePct": 6.0, "payments": 10}]);
    for model in MODELS {
        let plain = base_loan(model, "2026-03-15", paid.clone(), json!({}));
        let with_m = base_loan(model, "2026-03-15", paid.clone(), json!({"changes": chg}));
        let p_bills: Vec<(String, i64)> = eval_cert(&plain).bills.into_iter().map(|b| (b.due_date, b.total_due_cents)).collect();
        let m_bills: Vec<(String, i64)> = eval_cert(&with_m).bills.into_iter().map(|b| (b.due_date, b.total_due_cents)).collect();
        assert_eq!(m_bills, p_bills, "{} future MODIFY leaked into 2026-03-15 bills", model);
    }
}

#[test]
fn issue_175_forgive_and_set_aside_after_paying_ahead() {
    for (chg_type, aside) in [("FORGIVE", 0i64), ("SET_ASIDE", 100_000i64)] {
        let paid = vec![
            json!({"id": "feb", "effectiveDate": "2026-02-01", "amountCents": 88_849}),
            json!({"id": "mar", "effectiveDate": "2026-03-01", "amountCents": 88_849}),
            json!({"id": "apr", "effectiveDate": "2026-03-05", "amountCents": 88_849}),
        ];
        let inp = base_loan(
            AMORTIZED,
            "2026-03-20",
            paid.clone(),
            json!({"changes": [{"id": "C", "type": chg_type, "effectiveDate": "2026-03-10", "principalCents": 100_000}]}),
        );
        let po_20 = eval_cert(&inp).summary.payoff_quote_cents;
        assert!((po_20 - (657_661 + aside)).abs() <= 2, "{} Mar 20: {}", chg_type, po_20);

        let inp_apr = base_loan(
            AMORTIZED,
            "2026-04-01",
            paid,
            json!({"changes": [{"id": "C", "type": chg_type, "effectiveDate": "2026-03-10", "principalCents": 100_000}]}),
        );
        let r_apr = eval_cert(&inp_apr);
        assert!((r_apr.summary.payoff_quote_cents - (660_381 + aside)).abs() <= 2);
        assert!((r_apr.bills[2].scheduled_interest_cents - 7_716).abs() <= 2);
    }

    // Large forgiveness cascades freed excess onto later open future bills before unallocated overpayment
    let paid_big = vec![
        json!({"id": "feb", "effectiveDate": "2026-02-01", "amountCents": 88_849}),
        json!({"id": "mar", "effectiveDate": "2026-03-01", "amountCents": 88_849}),
        json!({"id": "ahead", "effectiveDate": "2026-03-05", "amountCents": 88_849 * 3}),
    ];
    let cas = base_loan(
        AMORTIZED,
        "2026-06-01",
        paid_big,
        json!({"changes": [{"id": "C", "type": "FORGIVE", "effectiveDate": "2026-03-10", "principalCents": 500_000}]}),
    );
    let r = eval_cert(&cas);
    assert!(r.summary.remaining_principal_cents >= 0);
}

#[test]
fn issue_179_late_bill_before_small_last_bill_and_fees_flag() {
    for (extra, fees_flag) in [(756_080i64, false), (750_000i64, false), (756_080i64, true)] {
        for day in ["2026-04-02", "2026-04-14", "2026-04-28"] {
            let mut deps = vec![
                json!({"id": "feb", "effectiveDate": "2026-02-01", "amountCents": 88_849}),
                json!({"id": "mar", "effectiveDate": "2026-03-01", "amountCents": 88_849}),
                json!({"id": "ext", "effectiveDate": "2026-03-01", "amountCents": extra, "applyTo": ["PRINCIPAL"]}),
            ];
            let pre = eval_cert(&base_loan(AMORTIZED, day, deps.clone(), json!({"feesCountTowardDelinquency": fees_flag})));
            let open_rem = pre.bills.iter().find(|b| b.remaining_due_cents > 0).unwrap().remaining_due_cents;
            deps.push(json!({"id": "apr", "effectiveDate": day, "amountCents": open_rem}));
            let post = eval_cert(&base_loan(AMORTIZED, day, deps.clone(), json!({"feesCountTowardDelinquency": fees_flag})));
            assert_eq!(post.summary.total_past_due_cents, 0, "extra={} day={} flags={}", extra, day, fees_flag);
            assert_eq!(post.highlights.days_past_due, 0);
            let may = eval_cert(&base_loan(AMORTIZED, "2026-05-01", deps, json!({"feesCountTowardDelinquency": fees_flag})));
            assert_eq!(may.summary.total_past_due_cents, 0);
            assert_eq!(may.highlights.days_past_due, 0);
        }
    }
}

#[test]
fn property_scale_family_3_eight_regressions_and_tamper_killer() {
    let cases: Vec<(&str, Value)> = vec![
        (
            "F3-2499",
            json!({"id":"F3-2499","name":"PropLoan","startDate":"2023-07-12","snapshotDate":"2023-10-20","principalCents":845458,"annualRateBps":2271,"termMonths":39,"billingModel":"AMORTIZED","allocationStrategy":"FIFO","convention":"ACTUAL_ACTUAL","roundingMode":"ROUND_HALF_EVEN","perTermFees":[{"period":1,"feeCents":2410,"label":"Late Fee"}],"deposits":[{"id":"D0","effectiveDate":"2023-11-25","amountCents":74474,"channel":"ACH","active":true},{"id":"D1","effectiveDate":"2023-09-09","amountCents":121835,"channel":"ACH","active":true}],"paymentFrequency":"MONTHLY","interestOnlyPeriods":2,"skippedPeriods":[2]}),
        ),
        (
            "F3-324",
            json!({"id":"F3-324","name":"PropLoan","startDate":"2025-09-18","snapshotDate":"2026-03-25","principalCents":630790,"annualRateBps":1047,"termMonths":33,"billingModel":"AMORTIZED","allocationStrategy":"LIFO","convention":"THIRTY_360","roundingMode":"ROUND_TO_EVEN","balanceModifications":[{"id":"BM1","effectiveDate":"2025-10-03","amountCents":93616,"reason":"Adjustment"}],"deposits":[{"id":"D0","effectiveDate":"2025-10-21","amountCents":14876,"channel":"ACH","active":true}],"paymentFrequency":"SEMI_MONTHLY","interestOnlyPeriods":2,"skippedPeriods":[2],"convertExcessToPrincipal":true}),
        ),
        (
            "F3-483",
            json!({"id":"F3-483","name":"PropLoan","startDate":"2024-04-22","snapshotDate":"2024-10-27","principalCents":1827744,"annualRateBps":681,"termMonths":12,"billingModel":"AMORTIZED","allocationStrategy":"CUSTOM_ORDER","convention":"ACTUAL_365","roundingMode":"ROUND_DOWN","customWaterfall":["PRINCIPAL","INTEREST","FEES"],"deposits":[{"id":"D0","effectiveDate":"2024-09-14","amountCents":346774,"channel":"ACH","active":true,"refunds":[{"id":"RF0","effectiveDate":"2024-09-16","amountCents":212899,"reason":"PartialRefund","mode":"CASH_REFUND"}]},{"id":"D1","effectiveDate":"2024-08-07","amountCents":608345,"channel":"ACH","active":true},{"id":"D2","effectiveDate":"2024-08-25","amountCents":380499,"channel":"ACH","active":true},{"id":"D3","effectiveDate":"2024-06-01","amountCents":534078,"channel":"ACH","active":true}],"paymentFrequency":"MONTHLY","convertExcessToPrincipal":true}),
        ),
        (
            "F3-232",
            json!({"id":"F3-232","name":"PropLoan","startDate":"2025-03-25","snapshotDate":"2025-10-16","principalCents":892427,"annualRateBps":1585,"termMonths":35,"billingModel":"AMORTIZED","allocationStrategy":"CUSTOM_ORDER","convention":"ACTUAL_365","roundingMode":"ROUND_HALF_UP","customWaterfall":["PRINCIPAL","FEES","INTEREST"],"deposits":[{"id":"D0","effectiveDate":"2025-09-11","amountCents":281567,"channel":"ACH","active":true},{"id":"D1","effectiveDate":"2025-06-22","amountCents":212948,"channel":"ACH","active":true},{"id":"D2","effectiveDate":"2025-08-04","amountCents":256804,"channel":"ACH","active":true},{"id":"D3","effectiveDate":"2025-10-09","amountCents":220050,"channel":"ACH","active":true,"refunds":[{"id":"RF3","effectiveDate":"2025-10-11","amountCents":206084,"reason":"PartialRefund","mode":"CASH_REFUND"}]}],"paymentFrequency":"SEMI_MONTHLY","interestOnlyPeriods":2}),
        ),
        (
            "F3-176",
            json!({"id":"F3-176","name":"PropLoan","startDate":"2026-08-22","snapshotDate":"2026-10-16","principalCents":480918,"annualRateBps":1210,"termMonths":32,"billingModel":"AMORTIZED","allocationStrategy":"CUSTOM_ORDER","convention":"ACTUAL_365","roundingMode":"ROUND_HALF_CEIL","customWaterfall":["FEES","PRINCIPAL","INTEREST"],"interestOnlyPeriods":2,"balanceModifications":[{"id":"BM1","effectiveDate":"2026-09-10","amountCents":-2174,"reason":"Adjustment"}],"deposits":[{"id":"D0","effectiveDate":"2026-09-25","amountCents":51302,"channel":"ACH","active":true}]}),
        ),
        (
            "F3-1428",
            json!({"id":"F3-1428","name":"PropLoan","startDate":"2026-03-16","snapshotDate":"2026-08-27","principalCents":489287,"annualRateBps":406,"termMonths":35,"billingModel":"AMORTIZED","allocationStrategy":"EQUAL_DISTRIBUTION","convention":"ACTUAL_360","roundingMode":"ROUND_FLOOR","paymentFrequency":"BI_WEEKLY","convertExcessToPrincipal":true,"interestOnlyPeriods":1,"balanceModifications":[{"id":"BM1","effectiveDate":"2026-04-25","amountCents":-69385,"reason":"Adjustment"}],"deposits":[{"id":"D0","effectiveDate":"2026-04-22","amountCents":149298,"channel":"ACH","active":true},{"id":"D1","effectiveDate":"2026-03-26","amountCents":142999,"channel":"ACH","active":true},{"id":"D2","effectiveDate":"2026-09-29","amountCents":48435,"channel":"ACH","active":true},{"id":"D3","effectiveDate":"2026-04-03","amountCents":141289,"channel":"ACH","active":true}]}),
        ),
        (
            "F3-2379",
            json!({"id":"F3-2379","name":"PropLoan","startDate":"2023-05-05","snapshotDate":"2023-11-09","principalCents":1633209,"annualRateBps":1260,"termMonths":7,"billingModel":"AMORTIZED","allocationStrategy":"FIFO","convention":"ACTUAL_ACTUAL","roundingMode":"ROUND_CEIL","paymentFrequency":"SEMI_MONTHLY","interestOnlyPeriods":2,"perTermFees":[{"period":1,"feeCents":557,"label":"Late Fee"}],"balanceModifications":[{"id":"BM1","effectiveDate":"2023-06-24","amountCents":-87829,"reason":"Adjustment"}],"deposits":[{"id":"D0","effectiveDate":"2023-05-24","amountCents":501331,"channel":"ACH","active":true},{"id":"D1","effectiveDate":"2023-08-22","amountCents":273619,"channel":"ACH","active":true},{"id":"D2","effectiveDate":"2023-11-06","amountCents":284820,"channel":"ACH","active":true,"refunds":[{"id":"RF2","effectiveDate":"2023-11-08","amountCents":279420,"reason":"PartialRefund"}]},{"id":"D3","effectiveDate":"2023-09-14","amountCents":268876,"channel":"ACH","active":true}]}),
        ),
    ];

    for (name, val) in cases {
        let inp: ServicingLoanInput = serde_json::from_value(val).unwrap();
        let rep = eval_cert(&inp);
        if name == "F3-1428" {
            assert_eq!(rep.summary.remaining_principal_cents, 0);
            assert_eq!(verify_servicing_report_invariants(&inp, &rep).unwrap().status, "CERTIFIED");
            let mut tampered = rep.clone();
            tampered.summary.unearned_interest_paid_cents = tampered.summary.unearned_interest_paid_cents.saturating_sub(335);
            assert_eq!(verify_servicing_report_invariants(&inp, &tampered).unwrap().status, "INVARIANT_FAILED");
        }
    }
}

#[test]
fn laws_sweep_seven_engine_regressions_and_certify() {
    let check_handoff = |label: &str, loan_v: Value, hand_over: &str, day: &str, deps: Vec<Value>| {
        let mut whole_v = loan_v.clone();
        whole_v["snapshotDate"] = json!(day);
        whole_v["deposits"] = Value::Array(deps.clone());
        let whole_inp: ServicingLoanInput = serde_json::from_value(whole_v.clone()).unwrap();
        let r1 = eval_cert(&whole_inp);

        let mut h_v = whole_v;
        h_v["snapshotDate"] = json!(hand_over);
        let opening = eval_cert(&serde_json::from_value(h_v).unwrap()).closing_snapshot;

        let mut second_v = loan_v;
        second_v["startDate"] = json!(hand_over);
        second_v["snapshotDate"] = json!(day);
        if let Some(rp) = opening.regular_payment_cents {
            second_v["contractPaymentCents"] = json!(rp);
        }
        if let Some(chgs) = second_v.get("changes").and_then(Value::as_array) {
            if let Some(sw) = chgs.iter().find(|c| {
                c.get("type").and_then(Value::as_str) == Some("FREQUENCY")
                    && c.get("effectiveDate").and_then(Value::as_str).is_some_and(|d| d <= hand_over)
            }) {
                second_v["paymentFrequency"] = sw["paymentFrequency"].clone();
            }
        }
        for key in ["deposits", "changes", "interestAdjustments", "balanceModifications", "fees"] {
            if key == "deposits" {
                let kept: Vec<Value> = deps
                    .iter()
                    .filter(|e| e.get("effectiveDate").and_then(Value::as_str).is_some_and(|d| d > hand_over))
                    .cloned()
                    .collect();
                second_v[key] = Value::Array(kept);
            } else if let Some(arr) = second_v.get(key).and_then(Value::as_array) {
                let kept: Vec<Value> = arr
                    .iter()
                    .filter(|e| e.get("effectiveDate").and_then(Value::as_str).is_some_and(|d| d > hand_over))
                    .cloned()
                    .collect();
                second_v[key] = Value::Array(kept);
            }
        }
        second_v["opening"] = serde_json::to_value(opening).unwrap();
        let r2 = eval_cert(&serde_json::from_value(second_v).unwrap());
        assert!(
            (r2.summary.payoff_quote_cents - r1.summary.payoff_quote_cents).abs() <= 2,
            "{} payoff mismatch: two={} vs one={}",
            label, r2.summary.payoff_quote_cents, r1.summary.payoff_quote_cents
        );
        assert!(
            (r2.summary.remaining_principal_cents - r1.summary.remaining_principal_cents).abs() <= 2,
            "{} prin mismatch: two={} vs one={}",
            label, r2.summary.remaining_principal_cents, r1.summary.remaining_principal_cents
        );
        let lp1 = r1.summary.projected_final_payment_cents.unwrap_or(0);
        let lp2 = r2.summary.projected_final_payment_cents.unwrap_or(0);
        assert!((lp2 - lp1).abs() <= 15, "{} lastPayment mismatch: two={} vs one={}", label, lp2, lp1);
    };

    // Pay-as-asked helper matching laws-on-every-event.test.mjs
    let pay_as_asked = |loan_v: &Value, until: &str| -> Vec<Value> {
        let mut paid: Vec<Value> = Vec::new();
        let eval_at = |d: &str, ps: &[Value]| -> twinpencils_core::servicing::ServicingEvaluationReport {
            let mut v = loan_v.clone();
            v["snapshotDate"] = json!(d);
            let filt: Vec<Value> = ps
                .iter()
                .filter(|p| p["effectiveDate"].as_str().unwrap() <= d)
                .cloned()
                .collect();
            v["deposits"] = Value::Array(filt);
            evaluate_servicing_loan(&serde_json::from_value(v).unwrap()).unwrap()
        };
        let mut day = loan_v["startDate"].as_str().unwrap().to_string();
        let mut rep = eval_at(&day, &paid);
        for k in 0..60 {
            let Some(next) = rep.bills.iter().find(|b| b.due_date.as_str() > day.as_str()) else { break };
            if next.due_date.as_str() > until {
                break;
            }
            day = next.due_date.clone();
            let asks = eval_at(&day, &paid)
                .bills
                .iter()
                .find(|b| b.due_date == day)
                .map_or(0, |b| b.remaining_due_cents);
            if asks > 0 {
                paid.push(json!({"id": format!("P{}", k), "effectiveDate": day, "amountCents": asks}));
            }
            let next_d = twinpencils_core::date::Ymd::parse(&day).unwrap().add_days(1).to_iso();
            rep = eval_at(&next_d, &paid);
        }
        paid
    };

    // C3: AMORTIZED positive interestAdjustment handoff
    let c3 = json!({"id":"L","name":"L","startDate":"2025-11-08","principalCents":2070000,"annualRatePct":18.84,"termMonths":15,"billingModel":"AMORTIZED","convention":"ACTUAL_365","roundingMode":"ROUND_HALF_UP","allocationStrategy":"FIFO","contractPaymentCents":155924,"interestAdjustments":[{"id":"a","effectiveDate":"2026-03-18","amountCents":15400}]});
    check_handoff("C3", c3.clone(), "2026-04-01", "2026-05-13", pay_as_asked(&c3, "2026-05-13"));

    // C4: DSI THIRTY_360_US stretch origin across WAIVED skip
    let c4 = json!({"id":"L","name":"L","startDate":"2025-03-17","principalCents":2260000,"annualRatePct":7.75,"termMonths":9,"billingModel":"DAILY_SIMPLE_INTEREST","convention":"THIRTY_360_US","roundingMode":"ROUND_HALF_UP","allocationStrategy":"FIFO","contractPaymentCents":259290,"changes":[{"type":"SKIP","id":"c","effectiveDate":"2025-07-12","dueDate":"2025-07-17","interest":"WAIVED"}]});
    check_handoff("C4", c4.clone(), "2025-07-26", "2025-08-10", pay_as_asked(&c4, "2025-08-10"));

    // C5: MOB handoff while accrualSuspended
    let c5 = json!({"id":"L","name":"L","startDate":"2025-03-28","principalCents":2990000,"annualRatePct":23.82,"termMonths":15,"billingModel":"MONTHLY_ON_BALANCE","convention":"ACTUAL_365","roundingMode":"ROUND_HALF_UP","allocationStrategy":"FIFO","contractPaymentCents":232437,"changes":[{"type":"ACCRUAL_SUSPEND","id":"s","effectiveDate":"2025-07-05"},{"type":"ACCRUAL_RESUME","id":"r","effectiveDate":"2025-08-05"}]});
    check_handoff("C5", c5.clone(), "2025-08-02", "2025-08-14", pay_as_asked(&c5, "2025-08-14"));

    // C6a & C6b: FREQUENCY mid-month handoff (MOB & AMORTIZED)
    let c6a = json!({"id":"L","name":"L","startDate":"2025-02-15","principalCents":1810000,"annualRatePct":11.4,"termMonths":15,"billingModel":"MONTHLY_ON_BALANCE","convention":"THIRTY_360_US","roundingMode":"ROUND_HALF_UP","allocationStrategy":"FIFO","contractPaymentCents":130040,"changes":[{"type":"FREQUENCY","id":"c","effectiveDate":"2025-05-25","paymentFrequency":"BI_WEEKLY","firstDueDate":"2025-06-15"}]});
    check_handoff("C6a", c6a.clone(), "2025-05-21", "2025-07-17", pay_as_asked(&c6a, "2025-07-17"));
    let c6b = json!({"id":"L","name":"L","startDate":"2025-08-15","principalCents":2060000,"annualRatePct":19.83,"termMonths":9,"billingModel":"AMORTIZED","convention":"THIRTY_360","roundingMode":"ROUND_HALF_UP","allocationStrategy":"FIFO","contractPaymentCents":248214,"changes":[{"type":"FREQUENCY","id":"c","effectiveDate":"2025-11-30","paymentFrequency":"BI_WEEKLY","firstDueDate":"2025-12-15"}]});
    check_handoff("C6b", c6b.clone(), "2025-11-28", "2026-01-05", pay_as_asked(&c6b, "2026-01-05"));

    // C7: SET_ASIDE handoff across all 3 models
    for (m, start, sa_d, ho, day, pmt, prin) in [
        (DAILY, "2025-02-15", "2025-05-29", "2025-08-02", "2025-08-25", 104516, 1390000),
        (MONTHLY, "2025-11-25", "2026-03-06", "2026-03-25", "2026-05-23", 31476, 360000),
        (AMORTIZED, "2025-06-23", "2025-09-26", "2025-11-05", "2025-12-02", 27999, 320000),
    ] {
        let c7 = json!({"id":"L","name":"L","startDate":start,"principalCents":prin,"annualRatePct":9.1,"termMonths":12,"billingModel":m,"convention":"ACTUAL_360","roundingMode":"ROUND_HALF_UP","allocationStrategy":"FIFO","contractPaymentCents":pmt,"changes":[{"type":"SET_ASIDE","id":"c","effectiveDate":sa_d,"principalCents":75000}]});
        check_handoff(&format!("C7-{}", m), c7.clone(), ho, day, pay_as_asked(&c7, day));
    }

    // C9: DSI MODIFY Phase B after cash refund (all 4 variants)
    for (lbl, chg) in [
        ("rate", json!({"type":"MODIFY","id":"c","effectiveDate":"2025-06-07","firstDueDate":"2025-07-05","annualRatePct":12,"payments":10})),
        ("keep", json!({"type":"MODIFY","id":"c","effectiveDate":"2025-06-07","firstDueDate":"2025-07-05","payments":10,"unpaidInterest":"KEEP"})),
        ("forgive", json!({"type":"MODIFY","id":"c","effectiveDate":"2025-06-07","firstDueDate":"2025-07-05","payments":10,"unpaidInterest":"FORGIVE"})),
        ("cap", json!({"type":"MODIFY","id":"c","effectiveDate":"2025-06-07","firstDueDate":"2025-07-05","payments":10,"unpaidInterest":"ADD_TO_PRINCIPAL"})),
    ] {
        let c9 = json!({"id":"L","name":"L","startDate":"2025-03-05","principalCents":1010000,"annualRatePct":20.27,"termMonths":9,"billingModel":"DAILY_SIMPLE_INTEREST","convention":"ACTUAL_365","roundingMode":"ROUND_HALF_UP","allocationStrategy":"FIFO","contractPaymentCents":121972,"changes":[chg]});
        let without = pay_as_asked(&c9, "2025-07-10");
        let bill = without.iter().find(|p| p["effectiveDate"] == "2025-06-05").unwrap().clone();
        let mut with_it = without.clone();
        let mut twice = bill;
        twice["id"] = json!("again");
        twice["refunds"] = json!([{"id":"R","effectiveDate":"2025-06-16","amountCents":twice["amountCents"]}]);
        with_it.push(twice);
        let mut v_wo = c9.clone(); v_wo["snapshotDate"] = json!("2025-07-10"); v_wo["deposits"] = Value::Array(without);
        let mut v_wi = c9; v_wi["snapshotDate"] = json!("2025-07-10"); v_wi["deposits"] = Value::Array(with_it);
        let r_wo = eval_cert(&serde_json::from_value(v_wo).unwrap());
        let r_wi = eval_cert(&serde_json::from_value(v_wi).unwrap());
        assert_eq!(r_wi.summary.total_past_due_cents, r_wo.summary.total_past_due_cents, "C9 {} pastDue", lbl);
        assert_eq!(r_wi.highlights.days_past_due, r_wo.highlights.days_past_due, "C9 {} dpd", lbl);
    }

    // C10a: MOB earlyPaymentWindowDays follows active BI_WEEKLY frequency after FREQUENCY change
    let c10a = json!({"id":"L","name":"L","startDate":"2025-04-07","principalCents":600000,"annualRatePct":15.95,"termMonths":9,"billingModel":"MONTHLY_ON_BALANCE","convention":"THIRTY_360_US","roundingMode":"ROUND_HALF_UP","allocationStrategy":"FIFO","contractPaymentCents":71175,"changes":[{"type":"FREQUENCY","id":"c","effectiveDate":"2025-07-14","paymentFrequency":"BI_WEEKLY","firstDueDate":"2025-08-07"}]});
    let without = pay_as_asked(&c10a, "2025-08-16");
    let bill = without.iter().find(|p| p["effectiveDate"] == "2025-08-07").unwrap().clone();
    let mut with_it = without.clone();
    let mut twice = bill;
    twice["id"] = json!("again");
    twice["refunds"] = json!([{"id":"R","effectiveDate":"2025-08-15","amountCents":twice["amountCents"]}]);
    with_it.push(twice);
    let mut v_wo = c10a.clone(); v_wo["snapshotDate"] = json!("2025-08-16"); v_wo["deposits"] = Value::Array(without);
    let mut v_wi = c10a; v_wi["snapshotDate"] = json!("2025-08-16"); v_wi["deposits"] = Value::Array(with_it);
    let r_wo = eval_cert(&serde_json::from_value(v_wo).unwrap());
    let r_wi = eval_cert(&serde_json::from_value(v_wi).unwrap());
    assert!(
        r_wi.summary.payoff_quote_cents <= r_wo.summary.payoff_quote_cents + 2,
        "C10a payoff rose after duplicate payment + refund: {} vs {}",
        r_wi.summary.payoff_quote_cents,
        r_wo.summary.payoff_quote_cents
    );
}

#[test]
fn laws_sweep_five_edge_case_regressions_s1_to_s5() {
    let pay_as_asked = |loan_v: &Value, until: &str| -> Vec<Value> {
        let mut paid: Vec<Value> = Vec::new();
        let eval_at = |d: &str, ps: &[Value]| -> twinpencils_core::servicing::ServicingEvaluationReport {
            let mut v = loan_v.clone();
            v["snapshotDate"] = json!(d);
            let filt: Vec<Value> = ps
                .iter()
                .filter(|p| p["effectiveDate"].as_str().unwrap() <= d)
                .cloned()
                .collect();
            v["deposits"] = Value::Array(filt);
            evaluate_servicing_loan(&serde_json::from_value(v).unwrap()).unwrap()
        };
        let mut day = loan_v["startDate"].as_str().unwrap().to_string();
        let mut rep = eval_at(&day, &paid);
        for k in 0..60 {
            let Some(next) = rep.bills.iter().find(|b| b.due_date.as_str() > day.as_str()) else { break };
            if next.due_date.as_str() > until {
                break;
            }
            day = next.due_date.clone();
            let asks = eval_at(&day, &paid)
                .bills
                .iter()
                .find(|b| b.due_date == day)
                .map_or(0, |b| b.remaining_due_cents);
            if asks > 0 {
                paid.push(json!({"id": format!("P{}", k), "effectiveDate": day, "amountCents": asks}));
            }
            let next_d = twinpencils_core::date::Ymd::parse(&day).unwrap().add_days(1).to_iso();
            rep = eval_at(&next_d, &paid);
        }
        paid
    };
    let seen_r = |loan: &Value, day: &str| {
        let mut v = loan.clone();
        v["snapshotDate"] = json!(day);
        eval_cert(&serde_json::from_value(v).unwrap())
    };
    let next_unpaid_bill = |r: &twinpencils_core::servicing::ServicingEvaluationReport, day: &str| {
        r.bills
            .iter()
            .find(|b| b.due_date.as_str() > day && b.remaining_due_cents > 0)
            .map(|b| b.total_due_cents)
            .unwrap_or(0)
    };
    let check_handoff_exact = |label: &str, base: &Value, hand_over: &str, day: &str| {
        let deps = pay_as_asked(base, day);
        let mut whole = base.clone();
        whole["deposits"] = Value::Array(deps.clone());
        let r_one = seen_r(&whole, day);
        let opening = serde_json::to_value(seen_r(&whole, hand_over).closing_snapshot).unwrap();
        let mut second = base.clone();
        second["startDate"] = json!(hand_over);
        second["opening"] = opening.clone();
        second
            .as_object_mut()
            .unwrap()
            .remove("interestOnlyPeriods");
        if second.get("contractPaymentCents").is_some() {
            if let Some(rp) = opening.get("regularPaymentCents") {
                second["contractPaymentCents"] = rp.clone();
            }
        }
        if let Some(arr) = base.get("changes").and_then(|v| v.as_array()) {
            if let Some(sw) = arr
                .iter()
                .find(|c| c["type"] == "FREQUENCY" && c["effectiveDate"].as_str().unwrap_or("") <= hand_over)
            {
                second["paymentFrequency"] = sw["paymentFrequency"].clone();
            }
        }
        for key in [
            "deposits",
            "changes",
            "interestAdjustments",
            "balanceModifications",
            "fees",
        ] {
            if let Some(arr) = whole.get(key).and_then(|v| v.as_array()) {
                let kept: Vec<Value> = arr
                    .iter()
                    .filter(|e| e["effectiveDate"].as_str().unwrap_or("") > hand_over)
                    .cloned()
                    .collect();
                second[key] = Value::Array(kept);
            }
        }
        let r_two = seen_r(&second, day);
        assert_eq!(r_two.summary.payoff_quote_cents, r_one.summary.payoff_quote_cents, "{label} payoff");
        assert_eq!(r_two.summary.remaining_principal_cents, r_one.summary.remaining_principal_cents, "{label} prin");
        assert_eq!(r_two.summary.total_past_due_cents, r_one.summary.total_past_due_cents, "{label} pastDue");
        assert_eq!(r_two.highlights.days_past_due, r_one.highlights.days_past_due, "{label} dpd");
        assert_eq!(next_unpaid_bill(&r_two, day), next_unpaid_bill(&r_one, day), "{label} nextBill");
        assert_eq!(
            r_two.summary.projected_final_payment_cents,
            r_one.summary.projected_final_payment_cents,
            "{label} lastPayment"
        );
    };

    // S1: AMORTIZED THIRTY_360_US BI_WEEKLY handoff parity + standalone BI_WEEKLY handoff on day 19 and day 30
    let s1 = json!({
        "id": "S1", "name": "S1",
        "startDate": "2025-01-30",
        "principalCents": 1_830_000,
        "annualRatePct": 9.21,
        "termMonths": 15,
        "billingModel": "AMORTIZED",
        "convention": "THIRTY_360_US",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "contractPaymentCents": 129_624,
        "changes": [{
            "type": "FREQUENCY", "id": "c",
            "effectiveDate": "2025-05-17",
            "paymentFrequency": "BI_WEEKLY",
            "firstDueDate": "2025-05-30"
        }]
    });
    check_handoff_exact("S1-freq", &s1, "2025-07-19", "2025-08-07");
    let s1_standalone = json!({
        "id": "S1b", "name": "S1b",
        "startDate": "2025-01-30",
        "principalCents": 1_000_000,
        "annualRatePct": 10.0,
        "termMonths": 20,
        "paymentFrequency": "BI_WEEKLY",
        "billingModel": "AMORTIZED",
        "convention": "THIRTY_360_US",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO"
    });
    check_handoff_exact("S1-bw-d19", &s1_standalone, "2025-05-19", "2025-07-15");
    check_handoff_exact("S1-bw-d30", &s1_standalone, "2025-05-30", "2025-07-15");

    // S2: AMORTIZED THIRTY_360_US MODIFY ADD_TO_PRINCIPAL handoff parity (mv.eff.day=10 vs mod_anchor=31)
    let s2 = json!({
        "id": "S2", "name": "S2",
        "startDate": "2025-01-31",
        "principalCents": 1_140_000,
        "annualRatePct": 9.8,
        "termMonths": 9,
        "billingModel": "AMORTIZED",
        "convention": "THIRTY_360_US",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "contractPaymentCents": 131_895,
        "changes": [{
            "type": "MODIFY", "id": "c",
            "effectiveDate": "2025-05-10",
            "firstDueDate": "2025-05-31",
            "payments": 10,
            "unpaidInterest": "ADD_TO_PRINCIPAL"
        }]
    });
    check_handoff_exact("S2", &s2, "2025-07-27", "2025-08-19");

    // S3: AMORTIZED THIRTY_360_US interestAdjustmentCreditToPrincipal: true — no due-date payoff jump
    let s3a = json!({
        "id": "S3a", "name": "S3a",
        "startDate": "2025-01-19",
        "principalCents": 970_000,
        "annualRatePct": 22.44,
        "termMonths": 12,
        "billingModel": "AMORTIZED",
        "convention": "THIRTY_360_US",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "contractPaymentCents": 90_992,
        "interestAdjustmentCreditToPrincipal": true,
        "interestAdjustments": [{"id": "a", "effectiveDate": "2025-05-23", "amountCents": -72_900}]
    });
    let s3a_deps = pay_as_asked(&s3a, "2025-06-18");
    let mut s3a_18 = s3a.clone();
    s3a_18["deposits"] = Value::Array(s3a_deps.clone());
    let mut s3a_19 = s3a.clone();
    s3a_19["deposits"] = Value::Array(s3a_deps);
    let r_s3a_18 = seen_r(&s3a_18, "2025-06-18");
    let r_s3a_19 = seen_r(&s3a_19, "2025-06-19");
    let daily_s3a = ((r_s3a_18.summary.remaining_principal_cents as f64) * 0.2244 / 360.0).ceil() as i64;
    let jump_s3a = r_s3a_19.summary.payoff_quote_cents - r_s3a_18.summary.payoff_quote_cents;
    assert!(
        jump_s3a >= -1 && jump_s3a <= daily_s3a + 2,
        "S3a due-date payoff jumped: {} -> {} (delta={}, max={})",
        r_s3a_18.summary.payoff_quote_cents,
        r_s3a_19.summary.payoff_quote_cents,
        jump_s3a,
        daily_s3a + 2
    );
    check_handoff_exact("S3a-ho", &s3a, "2025-06-10", "2025-06-25");

    let s3b = json!({
        "id": "S3b", "name": "S3b",
        "startDate": "2025-09-01",
        "principalCents": 230_000,
        "annualRatePct": 20.6,
        "termMonths": 9,
        "billingModel": "AMORTIZED",
        "convention": "THIRTY_360_US",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "contractPaymentCents": 27_799,
        "interestAdjustmentCreditToPrincipal": true,
        "interestAdjustments": [{"id": "a", "effectiveDate": "2026-01-15", "amountCents": -58_200}]
    });
    let s3b_deps = pay_as_asked(&s3b, "2026-01-31");
    let mut s3b_31 = s3b.clone();
    s3b_31["deposits"] = Value::Array(s3b_deps.clone());
    let mut s3b_01 = s3b.clone();
    s3b_01["deposits"] = Value::Array(s3b_deps);
    let r_s3b_31 = seen_r(&s3b_31, "2026-01-31");
    let r_s3b_01 = seen_r(&s3b_01, "2026-02-01");
    let daily_s3b = ((r_s3b_31.summary.remaining_principal_cents as f64) * 0.206 / 360.0).ceil() as i64;
    let jump_s3b = r_s3b_01.summary.payoff_quote_cents - r_s3b_31.summary.payoff_quote_cents;
    assert!(
        jump_s3b >= -1 && jump_s3b <= daily_s3b + 2,
        "S3b due-date payoff jumped: {} -> {} (delta={}, max={})",
        r_s3b_31.summary.payoff_quote_cents,
        r_s3b_01.summary.payoff_quote_cents,
        jump_s3b,
        daily_s3b + 2
    );
    check_handoff_exact("S3b-ho", &s3b, "2026-01-20", "2026-02-10");

    // S4: DSI THIRTY_360 RATE RECALCULATE with future firstDueDate handoff (preserves pre-solved payment!)
    let s4 = json!({
        "id": "S4", "name": "S4",
        "startDate": "2025-08-26",
        "principalCents": 1_640_000,
        "annualRatePct": 14.01,
        "termMonths": 15,
        "billingModel": "DAILY_SIMPLE_INTEREST",
        "convention": "THIRTY_360",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "contractPaymentCents": 119_821,
        "changes": [{
            "type": "RATE", "id": "c",
            "effectiveDate": "2025-12-12",
            "annualRatePct": 10.0,
            "payment": "RECALCULATE",
            "firstDueDate": "2026-01-26"
        }]
    });
    check_handoff_exact("S4", &s4, "2025-12-22", "2026-02-14");
    // Adversarial: extra payment on 2025-12-15 (between eff=12-12 and handOver=12-22) must NOT re-solve payment on handoff!
    let mut s4_adv = s4.clone();
    let mut s4_adv_deps = pay_as_asked(&s4, "2026-02-14");
    s4_adv_deps.push(json!({"id": "extra1215", "effectiveDate": "2025-12-15", "amountCents": 150_000, "applyTo": ["PRINCIPAL"]}));
    s4_adv_deps.sort_by(|a, b| a["effectiveDate"].as_str().cmp(&b["effectiveDate"].as_str()));
    s4_adv["deposits"] = Value::Array(s4_adv_deps.clone());
    let r_s4_adv_one = seen_r(&s4_adv, "2026-02-14");
    let s4_adv_open = serde_json::to_value(seen_r(&s4_adv, "2025-12-22").closing_snapshot).unwrap();
    let mut s4_adv_two = s4.clone();
    s4_adv_two["startDate"] = json!("2025-12-22");
    s4_adv_two["opening"] = s4_adv_open.clone();
    s4_adv_two["contractPaymentCents"] = s4_adv_open["regularPaymentCents"].clone();
    s4_adv_two["changes"] = json!([]);
    s4_adv_two["deposits"] = Value::Array(
        s4_adv_deps
            .iter()
            .filter(|d| d["effectiveDate"].as_str().unwrap_or("") > "2025-12-22")
            .cloned()
            .collect(),
    );
    let r_s4_adv_two = seen_r(&s4_adv_two, "2026-02-14");
    assert_eq!(r_s4_adv_two.summary.payoff_quote_cents, r_s4_adv_one.summary.payoff_quote_cents, "S4-adv payoff");
    assert_eq!(r_s4_adv_two.summary.total_past_due_cents, r_s4_adv_one.summary.total_past_due_cents, "S4-adv pastDue");
    assert_eq!(next_unpaid_bill(&r_s4_adv_two, "2026-02-14"), next_unpaid_bill(&r_s4_adv_one, "2026-02-14"), "S4-adv nextBill");
    // Duplicate-ID idempotency: caller re-sending original RATE RECALCULATE must still honor pre-solved pending Payment
    let mut s4_dup = s4_adv_two;
    s4_dup["changes"] = s4["changes"].clone();
    let r_s4_dup = seen_r(&s4_dup, "2026-02-14");
    assert_eq!(r_s4_dup.summary.payoff_quote_cents, r_s4_adv_one.summary.payoff_quote_cents, "S4-dup payoff");
    assert_eq!(next_unpaid_bill(&r_s4_dup, "2026-02-14"), next_unpaid_bill(&r_s4_adv_one, "2026-02-14"), "S4-dup nextBill");

    // S5: DSI ACTUAL_365 FREQUENCY (BI_WEEKLY & SEMI_MONTHLY) after duplicate payment + cash refund
    for (lbl, freq) in [("BI_WEEKLY", "BI_WEEKLY"), ("SEMI_MONTHLY", "SEMI_MONTHLY")] {
        let s5 = json!({
            "id": "S5", "name": "S5",
            "startDate": "2025-04-27",
            "principalCents": 2_650_000,
            "annualRatePct": 15.22,
            "termMonths": 12,
            "billingModel": "DAILY_SIMPLE_INTEREST",
            "convention": "ACTUAL_365",
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "contractPaymentCents": 239_504,
            "changes": [{
                "type": "FREQUENCY", "id": "c",
                "effectiveDate": "2025-08-03",
                "paymentFrequency": freq,
                "firstDueDate": "2025-08-27"
            }]
        });
        let without = pay_as_asked(&s5, "2025-09-19");
        let bill = without.iter().find(|p| p["effectiveDate"] == "2025-07-27").unwrap().clone();
        let mut with_it = without.clone();
        let mut twice = bill;
        twice["id"] = json!("again");
        twice["refunds"] = json!([{"id": "R", "effectiveDate": "2025-08-07", "amountCents": twice["amountCents"]}]);
        with_it.push(twice);
        let mut v_wo = s5.clone();
        v_wo["snapshotDate"] = json!("2025-09-19");
        v_wo["deposits"] = Value::Array(without);
        let mut v_wi = s5;
        v_wi["snapshotDate"] = json!("2025-09-19");
        v_wi["deposits"] = Value::Array(with_it);
        let r_wo = eval_cert(&serde_json::from_value(v_wo).unwrap());
        let r_wi = eval_cert(&serde_json::from_value(v_wi).unwrap());
        assert_eq!(r_wi.summary.total_past_due_cents, r_wo.summary.total_past_due_cents, "S5 {lbl} pastDue");
        assert_eq!(r_wi.highlights.days_past_due, r_wo.highlights.days_past_due, "S5 {lbl} dpd");
        assert!(
            r_wi.summary.payoff_quote_cents <= r_wo.summary.payoff_quote_cents + 2,
            "S5 {lbl} payoff rose after duplicate payment + refund: {} vs {}",
            r_wi.summary.payoff_quote_cents,
            r_wo.summary.payoff_quote_cents
        );
    }
}

#[test]
fn laws_sweep_holdout_20261227_regressions() {
    let pay_as_asked = |loan_v: &Value, until: &str| -> Vec<Value> {
        let mut paid: Vec<Value> = Vec::new();
        let eval_at = |d: &str, ps: &[Value]| -> twinpencils_core::servicing::ServicingEvaluationReport {
            let mut v = loan_v.clone();
            v["snapshotDate"] = json!(d);
            let filt: Vec<Value> = ps
                .iter()
                .filter(|p| p["effectiveDate"].as_str().unwrap() <= d)
                .cloned()
                .collect();
            v["deposits"] = Value::Array(filt);
            evaluate_servicing_loan(&serde_json::from_value(v).unwrap()).unwrap()
        };
        let mut day = loan_v["startDate"].as_str().unwrap().to_string();
        let mut rep = eval_at(&day, &paid);
        for k in 0..60 {
            let Some(next) = rep.bills.iter().find(|b| b.due_date.as_str() > day.as_str()) else { break };
            if next.due_date.as_str() > until {
                break;
            }
            day = next.due_date.clone();
            let asks = eval_at(&day, &paid)
                .bills
                .iter()
                .find(|b| b.due_date == day)
                .map_or(0, |b| b.remaining_due_cents);
            if asks > 0 {
                paid.push(json!({"id": format!("P{}", k), "effectiveDate": day, "amountCents": asks}));
            }
            let next_d = twinpencils_core::date::Ymd::parse(&day).unwrap().add_days(1).to_iso();
            rep = eval_at(&next_d, &paid);
        }
        paid
    };
    let check_handoff_exact = |label: &str, base: &Value, hand_over: &str, day: &str| {
        let deps = pay_as_asked(base, day);
        let mut whole = base.clone();
        whole["deposits"] = Value::Array(deps.clone());
        let mut w_ho = whole.clone();
        w_ho["snapshotDate"] = json!(hand_over);
        let mut w_day = whole.clone();
        w_day["snapshotDate"] = json!(day);
        let r_one = eval_cert(&serde_json::from_value(w_day).unwrap());
        let opening = serde_json::to_value(eval_cert(&serde_json::from_value(w_ho).unwrap()).closing_snapshot).unwrap();
        let mut second = base.clone();
        second["startDate"] = json!(hand_over);
        second["snapshotDate"] = json!(day);
        second["opening"] = opening.clone();
        if let Some(rp) = opening.get("regularPaymentCents") {
            second["contractPaymentCents"] = rp.clone();
        }
        if let Some(arr) = base.get("changes").and_then(|v| v.as_array()) {
            if let Some(sw) = arr
                .iter()
                .find(|c| c["type"] == "FREQUENCY" && c["effectiveDate"].as_str().unwrap_or("") <= hand_over)
            {
                second["paymentFrequency"] = sw["paymentFrequency"].clone();
            }
        }
        for key in ["deposits", "changes"] {
            if let Some(arr) = whole.get(key).and_then(|v| v.as_array()) {
                let kept: Vec<Value> = arr
                    .iter()
                    .filter(|e| e["effectiveDate"].as_str().unwrap_or("") > hand_over)
                    .cloned()
                    .collect();
                second[key] = Value::Array(kept);
            }
        }
        let r_two = eval_cert(&serde_json::from_value(second).unwrap());
        assert_eq!(r_two.summary.payoff_quote_cents, r_one.summary.payoff_quote_cents, "{label} payoff");
        assert_eq!(r_two.summary.remaining_principal_cents, r_one.summary.remaining_principal_cents, "{label} prin");
        assert_eq!(
            r_two.summary.projected_final_payment_cents,
            r_one.summary.projected_final_payment_cents,
            "{label} lastPayment"
        );
    };

    // H3: dynamic anchor_schedule updates on MODIFY and FREQUENCY (DSI THIRTY_360_US)
    check_handoff_exact(
        "H3-mod-1129",
        &json!({"id":"L","name":"L","startDate":"2025-07-19","principalCents":2870000,"annualRatePct":23.54,"termMonths":15,"billingModel":"DAILY_SIMPLE_INTEREST","convention":"THIRTY_360_US","roundingMode":"ROUND_HALF_UP","allocationStrategy":"FIFO","contractPaymentCents":222719,"changes":[{"type":"MODIFY","id":"c","effectiveDate":"2025-10-22","firstDueDate":"2025-11-29","payments":10}]}),
        "2025-12-19",
        "2026-02-19",
    );
    check_handoff_exact(
        "H3-mod-keep-0228",
        &json!({"id":"L","name":"L","startDate":"2025-10-29","principalCents":740000,"annualRatePct":15.05,"termMonths":15,"billingModel":"DAILY_SIMPLE_INTEREST","convention":"THIRTY_360_US","roundingMode":"ROUND_HALF_UP","allocationStrategy":"FIFO","contractPaymentCents":54427,"changes":[{"type":"MODIFY","id":"c","effectiveDate":"2026-02-18","firstDueDate":"2026-02-28","payments":10,"unpaidInterest":"KEEP"}]}),
        "2026-02-21",
        "2026-04-20",
    );
    check_handoff_exact(
        "H3-freq-bw-0228",
        &json!({"id":"L","name":"L","startDate":"2025-10-30","principalCents":1850000,"annualRatePct":6.76,"termMonths":9,"billingModel":"DAILY_SIMPLE_INTEREST","convention":"THIRTY_360_US","roundingMode":"ROUND_HALF_UP","allocationStrategy":"FIFO","contractPaymentCents":211389,"changes":[{"type":"FREQUENCY","id":"c","effectiveDate":"2026-02-10","paymentFrequency":"BI_WEEKLY","firstDueDate":"2026-02-28"}]}),
        "2026-02-12",
        "2026-03-07",
    );

    // H1: DUE_DATE move 2025-08-21 -> 2025-08-31 transitions THIRTY_360_US anchor inside verify_daily_accrual_sanity
    let h1 = json!({"id":"L","name":"L","startDate":"2025-04-21","principalCents":330000,"annualRatePct":20.69,"termMonths":15,"billingModel":"DAILY_SIMPLE_INTEREST","convention":"THIRTY_360_US","roundingMode":"ROUND_HALF_UP","allocationStrategy":"FIFO","contractPaymentCents":25155,"changes":[{"type":"DUE_DATE","id":"c","effectiveDate":"2025-07-22","dueDate":"2025-08-21","newDueDate":"2025-08-31"}]});
    for day in ["2025-09-04", "2025-10-04"] {
        let mut v = h1.clone();
        v["snapshotDate"] = json!(day);
        v["deposits"] = Value::Array(pay_as_asked(&h1, day));
        let _ = eval_cert(&serde_json::from_value(v).unwrap());
    }
}
