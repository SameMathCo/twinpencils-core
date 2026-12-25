//! Regression, edge-case, handoff, warning, and tamper-killer suite for Issue #196
//! ("Running list 7"), Question 1 (`PER_TERM_FEES_NOT_CARRIED_AFTER_AGREEMENT`), and
//! the `fixed_monthly` term 1/2 exact `i128` fast paths (fixing Kani timeout).

use serde_json::{json, Value};
use twinpencils_core::bigint::{half_even_big, BigUint};
use twinpencils_core::date::Ymd;
use twinpencils_core::fixed_monthly::{
    try_level_payment_cents_millionths,
};
use twinpencils_core::formal_proofs::{
    certify_servicing_loan, verify_fixed_schedule_conservation, verify_servicing_report_invariants,
};
use twinpencils_core::servicing::{evaluate_servicing_loan, ServicingLoanInput};
use twinpencils_core::MAX_MONETARY_CENTS;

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

fn fees_12() -> Value {
    let items: Vec<Value> = (1..=12)
        .map(|p| json!({"period": p, "feeCents": 500, "label": "Fee"}))
        .collect();
    json!(items)
}

fn paid_feb_mar() -> Vec<Value> {
    vec![
        json!({"id": "P2", "effectiveDate": "2026-02-01", "amountCents": 88_849}),
        json!({"id": "P3", "effectiveDate": "2026-03-01", "amountCents": 88_849}),
    ]
}

fn skip_ev(due_date: &str, interest: &str) -> Value {
    json!({
        "id": format!("skip {due_date}"),
        "type": "SKIP",
        "effectiveDate": "2026-02-20",
        "dueDate": due_date,
        "interest": interest,
    })
}

fn eval_cert(
    loan: &Value,
    snapshot_date: &str,
) -> (
    ServicingLoanInput,
    twinpencils_core::servicing::ServicingEvaluationReport,
) {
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

fn pay_as_asked(loan: &Value, start_day: &str) -> (Value, String, i64) {
    let mut cur = loan.clone();
    let mut deps: Vec<Value> = loan
        .get("deposits")
        .and_then(|v| v.as_array())
        .cloned()
        .unwrap_or_default();
    let mut day = start_day.to_string();
    let mut last = 0i64;
    for i in 0..24 {
        cur["deposits"] = json!(deps);
        let (_, r) = eval_cert(&cur, &day);
        let Some(next) = r
            .bills
            .iter()
            .find(|b| b.due_date > day && b.remaining_due_cents > 0)
        else {
            break;
        };
        day = next.due_date.clone();
        let (_, on_due) = eval_cert(&cur, &day);
        last = on_due
            .bills
            .iter()
            .find(|b| b.due_date == day)
            .map(|b| b.remaining_due_cents)
            .unwrap_or(0);
        if last > 0 {
            deps.push(json!({
                "id": format!("PA{i}-{day}"),
                "effectiveDate": day,
                "amountCents": last,
            }));
        }
    }
    cur["deposits"] = json!(deps);
    (cur, day, last)
}

fn hand_over(loan: &Value, day: &str) -> Value {
    let (_, rep) = eval_cert(loan, day);
    let snap = serde_json::to_value(&rep.closing_snapshot).unwrap();
    let mut next = loan.clone();
    next["startDate"] = json!(day);
    next["opening"] = snap;
    next["principalCents"] = json!(rep.closing_snapshot.principal_cents);
    next["termMonths"] = json!(rep.closing_snapshot.payments_left);
    if let Some(rp) = rep.closing_snapshot.regular_payment_cents {
        next["contractPaymentCents"] = json!(rp);
    }
    if let Some(pf) = rep.closing_snapshot.payment_frequency {
        next["paymentFrequency"] = serde_json::to_value(pf).unwrap();
    }
    for key in ["deposits", "changes"] {
        if let Some(arr) = loan.get(key).and_then(|v| v.as_array()) {
            let later: Vec<Value> = arr
                .iter()
                .filter(|e| e["effectiveDate"].as_str().unwrap_or("") > day)
                .cloned()
                .collect();
            next[key] = json!(later);
        }
    }
    next
}

#[test]
fn issue_196_small_1_per_term_fees_on_skipped_bill_all_models() {
    for model in MODELS {
        let mut loan = base_loan(model);
        loan["perTermFees"] = fees_12();
        loan["changes"] = json!([skip_ev("2026-04-01", "NEXT_PAYMENTS")]);
        loan["deposits"] = json!([]);

        let mut cur = loan.clone();
        let mut deps: Vec<Value> = Vec::new();
        let mut day = "2026-01-01".to_string();
        for i in 0..24 {
            cur["deposits"] = json!(deps);
            let (_, r) = eval_cert(&cur, &day);
            let Some(next) = r
                .bills
                .iter()
                .find(|b| b.due_date > day && b.remaining_due_cents > 0)
            else {
                break;
            };
            day = next.due_date.clone();
            let (_, on_due) = eval_cert(&cur, &day);
            let ask = on_due
                .bills
                .iter()
                .find(|b| b.due_date == day)
                .unwrap()
                .remaining_due_cents;
            if ask > 0 {
                deps.push(json!({"id": format!("P{i}"), "effectiveDate": day, "amountCents": ask}));
            }
            cur["deposits"] = json!(deps);
            let check_day = format!("{}-10", &day[..7]);
            let (_, after) = eval_cert(&cur, &check_day);
            assert_eq!(
                after.summary.total_past_due_cents, 0,
                "{model} past due on {check_day}"
            );
            assert_eq!(
                after.highlights.days_past_due, 0,
                "{model} dpd on {check_day}"
            );
            assert_eq!(
                after.summary.unpaid_fees_cents, 0,
                "{model} unpaid fees on {check_day}"
            );
        }
        let (_, end) = eval_cert(&cur, &day);
        assert_eq!(end.summary.payoff_quote_cents, 0, "{model} payoff at end");
        assert_eq!(end.summary.unpaid_fees_cents, 0, "{model} unpaid fees at end");
        let april = end.bills.iter().find(|b| b.due_date == "2026-04-01").unwrap();
        assert_eq!(april.scheduled_fees_cents, 0, "{model} skipped April must have 0 fee");
    }
}

#[test]
fn issue_196_small_2_amortized_extra_principal_before_rate_recalculate() {
    let mut deps = paid_feb_mar();
    deps.push(json!({
        "id": "X",
        "effectiveDate": "2026-03-10",
        "amountCents": 100_000,
        "applyTo": ["PRINCIPAL"]
    }));
    let mut loan = base_loan("AMORTIZED");
    loan["deposits"] = json!(deps);
    let mut new_rate = loan.clone();
    new_rate["changes"] = json!([
        {"id": "R", "type": "RATE", "effectiveDate": "2026-04-01", "annualRatePct": 6.0, "payment": "RECALCULATE"}
    ]);

    let (_, r0) = eval_cert(&loan, "2026-03-10");
    assert_eq!(r0.summary.payoff_quote_cents, 841_514 + 2_525 - 100_000);
    for day in ["2026-03-10", "2026-03-20", "2026-03-31"] {
        let (_, base) = eval_cert(&loan, day);
        let (_, changed) = eval_cert(&new_rate, day);
        assert_eq!(
            changed.summary.payoff_quote_cents, base.summary.payoff_quote_cents,
            "payoff mismatch on {day}"
        );
    }
}

#[test]
fn issue_196_small_3_dsi_two_skips_and_whole_payment_ahead() {
    for (rule, extra, expected_last) in [
        ("WAIVED", 88_849, 87_794),
        ("WAIVED", 100_000, 87_551),
        ("AT_END", 88_849, 103_174),
        ("AT_END", 100_000, 102_748),
    ] {
        let mut deps = paid_feb_mar();
        deps.push(json!({"id": "EX", "effectiveDate": "2026-03-12", "amountCents": extra}));
        let mut loan = base_loan("DAILY_SIMPLE_INTEREST");
        loan["changes"] = json!([skip_ev("2026-04-01", rule), skip_ev("2026-06-01", rule)]);
        loan["deposits"] = json!(deps);

        let (_, snap) = eval_cert(&loan, "2026-03-20");
        assert_eq!(
            snap.bills.last().unwrap().total_due_cents,
            expected_last,
            "last bill shown ({rule}, {extra})"
        );
        let (_, _, asked) = pay_as_asked(&loan, "2026-03-20");
        assert_eq!(asked, expected_last, "last bill asked ({rule}, {extra})");
    }
}

#[test]
fn issue_196_small_4_six_handovers_and_large_forgive_excess() {
    let stop = [
        json!({"id": "stop", "type": "ACCRUAL_SUSPEND", "effectiveDate": "2026-03-05"}),
        json!({"id": "go", "type": "ACCRUAL_RESUME", "effectiveDate": "2026-04-05"}),
    ];
    let mut paid_plus_500 = paid_feb_mar();
    paid_plus_500.push(json!({"id": "EX", "effectiveDate": "2026-03-12", "amountCents": 50_000}));

    type HandoverCase = (
        &'static str,
        &'static str,
        Vec<Value>,
        Vec<Value>,
        &'static str,
        bool,
        &'static str,
        i64,
    );
    let cases: Vec<HandoverCase> = vec![
        (
            "DAILY_SIMPLE_INTEREST",
            "skip NEXT_BILL + suspend",
            paid_feb_mar(),
            vec![skip_ev("2026-04-01", "NEXT_BILL"), stop[0].clone(), stop[1].clone()],
            "2026-03-20",
            true,
            "2026-04-20",
            88_849 + 1_122,
        ),
        (
            "DAILY_SIMPLE_INTEREST",
            "skip NEXT_BILL + RATE 6% RECALC",
            paid_feb_mar(),
            vec![
                skip_ev("2026-04-01", "NEXT_BILL"),
                json!({"id": "R", "type": "RATE", "effectiveDate": "2026-03-25", "annualRatePct": 6.0, "payment": "RECALCULATE"}),
            ],
            "2026-03-20",
            true,
            "2026-04-20",
            86_483 + 7_574,
        ),
        (
            "DAILY_SIMPLE_INTEREST",
            "skip NEXT_BILL + TERM +3 RECALC",
            paid_feb_mar(),
            vec![
                skip_ev("2026-04-01", "NEXT_BILL"),
                json!({"id": "T", "type": "TERM", "effectiveDate": "2026-03-25", "addPayments": 3, "payment": "RECALCULATE"}),
            ],
            "2026-03-20",
            true,
            "2026-04-20",
            69_353 + 8_415,
        ),
        (
            "AMORTIZED",
            "DUE_DATE moved + suspend",
            paid_feb_mar(),
            vec![
                json!({"id": "D", "type": "DUE_DATE", "effectiveDate": "2026-03-02", "dueDate": "2026-04-01", "newDueDate": "2026-04-10"}),
                stop[0].clone(),
                stop[1].clone(),
            ],
            "2026-03-10",
            false,
            "2026-04-20",
            841_514 + 2_525 + 2_517,
        ),
        (
            "AMORTIZED",
            "$500 extra + MODIFY",
            paid_plus_500.clone(),
            vec![json!({"id": "C", "type": "MODIFY", "effectiveDate": "2026-03-25", "firstDueDate": "2026-05-01", "payments": 9})],
            "2026-03-20",
            false,
            "2026-03-25",
            841_514 + 6_732 - 50_000,
        ),
        (
            "AMORTIZED",
            "$500 extra + FORGIVE $1000",
            paid_plus_500.clone(),
            vec![json!({"id": "G", "type": "FORGIVE", "effectiveDate": "2026-03-25", "principalCents": 100_000})],
            "2026-03-20",
            false,
            "2026-04-01",
            741_514 + 6_732 + 1_483 - 50_000,
        ),
    ];

    for (model, label, deps, changes, hand_day, check_next_bill, on, expected) in cases {
        let mut loan = base_loan(model);
        loan["deposits"] = json!(deps);
        loan["changes"] = json!(changes);
        let handed = hand_over(&loan, hand_day);
        let (_, one) = eval_cert(&loan, on);
        let (_, next) = eval_cert(&handed, on);
        let got_one = if check_next_bill {
            one.bills
                .iter()
                .find(|b| b.due_date.as_str() > on && b.remaining_due_cents > 0)
                .unwrap()
                .remaining_due_cents
        } else {
            one.summary.payoff_quote_cents
        };
        let got_next = if check_next_bill {
            next.bills
                .iter()
                .find(|b| b.due_date.as_str() > on && b.remaining_due_cents > 0)
                .unwrap()
                .remaining_due_cents
        } else {
            next.summary.payoff_quote_cents
        };
        assert_eq!(got_one, expected, "{label}: one-piece");
        assert_eq!(got_next, expected, "{label}: handed-over");
    }

    // Large FORGIVE (excess > 0) on handed-over AMORTIZED with opening.paidAheadCents stays CERTIFIED and conserves payoff.
    let mut big_deps = paid_feb_mar();
    big_deps.push(json!({"id": "BIG", "effectiveDate": "2026-03-12", "amountCents": 180_000}));
    let mut big_loan = base_loan("AMORTIZED");
    big_loan["deposits"] = json!(big_deps);
    big_loan["changes"] = json!([
        {"id": "G", "type": "FORGIVE", "effectiveDate": "2026-03-25", "principalCents": 600_000}
    ]);
    let big_handed = hand_over(&big_loan, "2026-03-20");
    for d in ["2026-04-01", "2026-04-15", "2026-05-01"] {
        let (_, big_one) = eval_cert(&big_loan, d);
        let (_, big_next) = eval_cert(&big_handed, d);
        assert_eq!(
            big_next.summary.payoff_quote_cents,
            big_one.summary.payoff_quote_cents,
            "large FORGIVE excess handover payoff on {d}"
        );
    }

    // Partially paid-ahead excess > 0 handover ($800 extra -> handover -> $8,000 FORGIVE).
    let mut part_deps = paid_feb_mar();
    part_deps.push(json!({"id": "PART", "effectiveDate": "2026-03-12", "amountCents": 80_000}));
    let mut part_loan = base_loan("AMORTIZED");
    part_loan["deposits"] = json!(part_deps);
    part_loan["changes"] = json!([
        {"id": "G", "type": "FORGIVE", "effectiveDate": "2026-03-25", "principalCents": 800_000}
    ]);
    let part_handed = hand_over(&part_loan, "2026-03-20");
    let (_, part_one) = eval_cert(&part_loan, "2026-04-01");
    let (_, part_next) = eval_cert(&part_handed, "2026-04-01");
    assert_eq!(
        part_next.summary.payoff_quote_cents,
        part_one.summary.payoff_quote_cents,
        "partial paid-ahead FORGIVE excess handover payoff"
    );
}

#[test]
fn issue_196_small_5_per_term_fees_and_interest_credit_cert_and_tamper_killer() {
    let mut loan = base_loan("AMORTIZED");
    loan["perTermFees"] = fees_12();
    loan["deposits"] = json!(paid_feb_mar());
    let mut credit = loan.clone();
    credit["interestAdjustments"] = json!([
        {"id": "I", "effectiveDate": "2026-02-10", "amountCents": -2_000, "reason": "credit"}
    ]);
    let (_, base) = eval_cert(&loan, "2026-03-31");
    let (cr_inp, cr_rep) = eval_cert(&credit, "2026-03-31");
    assert_eq!(
        base.summary.payoff_quote_cents - cr_rep.summary.payoff_quote_cents,
        2_000
    );

    // Tamper killer: inflating remainingPrincipalCents by 1¢ must fail certification.
    let mut tampered_prin = cr_rep.clone();
    tampered_prin.summary.remaining_principal_cents += 1;
    let cert_p = verify_servicing_report_invariants(&cr_inp, &tampered_prin).expect("cert ok");
    assert_ne!(cert_p.status, "CERTIFIED", "tampered principal must fail cert");

    // Tamper killer: inflating accruedInterestToSnapshotCents by 1¢ must fail certification.
    let mut tampered_int = cr_rep;
    tampered_int.summary.accrued_interest_to_snapshot_cents += 1;
    let cert_i = verify_servicing_report_invariants(&cr_inp, &tampered_int).expect("cert ok");
    assert_ne!(cert_i.status, "CERTIFIED", "tampered interest must fail cert");
}

#[test]
fn issue_196_question_1_per_term_fees_warning_on_modify_and_frequency() {
    for change in [
        json!({"id": "M1", "type": "MODIFY", "effectiveDate": "2026-03-10", "firstDueDate": "2026-04-01", "payments": 10}),
        json!({"id": "F1", "type": "FREQUENCY", "effectiveDate": "2026-03-10", "paymentFrequency": "BI_WEEKLY", "firstDueDate": "2026-04-01"}),
    ] {
        let mut loan = base_loan("AMORTIZED");
        loan["perTermFees"] = fees_12();
        loan["deposits"] = json!(paid_feb_mar());
        loan["changes"] = json!([change]);
        let (_, rep) = eval_cert(&loan, "2026-04-15");
        let warns: Vec<_> = rep
            .warnings
            .iter()
            .filter(|w| w.code == "PER_TERM_FEES_NOT_CARRIED_AFTER_AGREEMENT")
            .collect();
        assert_eq!(warns.len(), 1, "expected exactly 1 PER_TERM_FEES_NOT_CARRIED_AFTER_AGREEMENT warning");
    }
}

fn biguint_level_payment_ref(principal_cents: i64, rate_millionths: i64, term_months: u32) -> i64 {
    let p = BigUint::from_u64(principal_cents as u64);
    let mut a = rate_millionths as u64;
    let mut b = 12_000_000u64;
    while b != 0 {
        let t = a % b;
        a = b;
        b = t;
    }
    let rn = BigUint::from_u64((rate_millionths as u64) / a);
    let rd = BigUint::from_u64(12_000_000u64 / a);
    let growth = rd.add(&rn).pow(term_months);
    let base_pow = rd.pow(term_months);
    let numerator = p.mul(&rn).mul(&growth);
    let denominator = rd.mul(&growth.sub(&base_pow));
    half_even_big(&numerator, &denominator).to_i64().unwrap()
}

#[test]
fn fixed_monthly_term_1_and_2_fast_paths_match_biguint_exactly() {
    for &p in &[1i64, 100, 1_000_000, MAX_MONETARY_CENTS] {
        for &rm in &[1i64, 59_900, 120_000, 1_234_567, 10_000_000] {
            for &term in &[1u32, 2] {
                let got = try_level_payment_cents_millionths(p, rm, term).expect("ok");
                let exp = biguint_level_payment_ref(p, rm, term);
                assert_eq!(got, exp, "mismatch for p={p}, rm={rm}, term={term}");
            }
        }
    }
}

fn pay_bills_until(base: &Value, extra: &[Value], until: &str) -> Vec<Value> {
    let mut deps: Vec<Value> = extra.to_vec();
    let start = base["startDate"].as_str().unwrap().to_string();
    let mut day = start;
    for k in 0..40 {
        let mut cur = base.clone();
        let mut filtered: Vec<Value> = deps
            .iter()
            .filter(|p| p["effectiveDate"].as_str().unwrap() <= day.as_str())
            .cloned()
            .collect();
        filtered.sort_by(|a, b| a["effectiveDate"].as_str().cmp(&b["effectiveDate"].as_str()));
        cur["deposits"] = json!(filtered);
        cur["snapshotDate"] = json!(day);
        let inp: ServicingLoanInput = serde_json::from_value(cur).expect("parse");
        let rep = evaluate_servicing_loan(&inp).expect("eval");
        let next_due = rep
            .bills
            .iter()
            .find(|b| b.due_date.as_str() > day.as_str())
            .map(|b| b.due_date.clone());
        let Some(nd) = next_due else { break };
        if nd.as_str() > until {
            break;
        }
        day = nd;
        let mut ask_in = base.clone();
        let mut f2: Vec<Value> = deps
            .iter()
            .filter(|p| p["effectiveDate"].as_str().unwrap() <= day.as_str())
            .cloned()
            .collect();
        f2.sort_by(|a, b| a["effectiveDate"].as_str().cmp(&b["effectiveDate"].as_str()));
        ask_in["deposits"] = json!(f2);
        ask_in["snapshotDate"] = json!(day);
        let ask_inp: ServicingLoanInput = serde_json::from_value(ask_in).expect("parse");
        let ask_rep = evaluate_servicing_loan(&ask_inp).expect("eval");
        if let Some(b) = ask_rep.bills.iter().find(|b| b.due_date == day) {
            if b.remaining_due_cents > 0 {
                deps.push(json!({
                    "id": format!("P{k}"),
                    "effectiveDate": day,
                    "amountCents": b.remaining_due_cents
                }));
            }
        }
    }
    deps.sort_by(|a, b| a["effectiveDate"].as_str().cmp(&b["effectiveDate"].as_str()));
    deps
}

fn hand_over_value(loan: &Value, hand_over: &str) -> Value {
    let mut snap_in = loan.clone();
    let deps: Vec<Value> = loan["deposits"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p["effectiveDate"].as_str().unwrap() <= hand_over)
        .collect();
    snap_in["deposits"] = json!(deps);
    snap_in["snapshotDate"] = json!(hand_over);
    let inp: ServicingLoanInput = serde_json::from_value(snap_in).expect("parse");
    let rep = evaluate_servicing_loan(&inp).expect("eval");
    let closing = serde_json::to_value(rep.closing_snapshot).expect("json");
    let mut out = loan.clone();
    out["startDate"] = json!(hand_over);
    out["principalCents"] = closing["principalCents"].clone();
    out["termMonths"] = closing["paymentsLeft"].clone();
    if out.get("contractPaymentCents").is_some() {
        out["contractPaymentCents"] = closing["regularPaymentCents"].clone();
    }
    if let Some(pf) = closing.get("paymentFrequency") {
        out["paymentFrequency"] = pf.clone();
    }
    out["opening"] = closing;
    out["deposits"] = json!(loan["deposits"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|p| p["effectiveDate"].as_str().unwrap() > hand_over)
        .collect::<Vec<_>>());
    out["changes"] = json!(loan["changes"]
        .as_array()
        .cloned()
        .unwrap_or_default()
        .into_iter()
        .filter(|c| c["effectiveDate"].as_str().unwrap() > hand_over)
        .collect::<Vec<_>>());
    out
}

#[test]
fn bug_b_extra_principal_then_rate_change_paid_ahead_never_raises_payoff() {
    let plain = json!({
        "id": "L", "name": "L", "startDate": "2025-02-06", "principalCents": 2_580_000,
        "annualRatePct": 14.26, "termMonths": 9, "billingModel": "AMORTIZED",
        "convention": "THIRTY_360", "roundingMode": "ROUND_HALF_UP", "allocationStrategy": "FIFO"
    });
    let (_, p_rep) = eval_cert(&plain, "2025-02-06");
    let mut base = plain;
    base["contractPaymentCents"] = json!(p_rep.summary.regular_payment_cents);
    base["changes"] = json!([
        {"id": "rc", "type": "RATE", "effectiveDate": "2025-06-06", "annualRatePct": 5, "payment": "RECALCULATE"}
    ]);
    let extra = [json!({"id": "xp", "effectiveDate": "2025-05-11", "amountCents": 34_200, "applyTo": ["PRINCIPAL"]})];
    let deps = pay_bills_until(&base, &extra, "2025-07-07");

    let mut without = base.clone();
    without["deposits"] = json!(deps);
    let (_, r_without) = eval_cert(&without, "2025-07-07");

    let mut more_deps = deps;
    more_deps.push(json!({"id": "dollar", "effectiveDate": "2025-05-30", "amountCents": 100}));
    more_deps.sort_by(|a, b| a["effectiveDate"].as_str().cmp(&b["effectiveDate"].as_str()));
    let mut with_dollar = base;
    with_dollar["deposits"] = json!(more_deps);
    let (_, r_with) = eval_cert(&with_dollar, "2025-07-07");

    let diff = r_without.summary.payoff_quote_cents - r_with.summary.payoff_quote_cents;
    assert!(
        diff >= 95,
        "paying $1.00 extra must reduce payoff by ~$1.00, got diff={diff}¢ (without={}, with={})",
        r_without.summary.payoff_quote_cents,
        r_with.summary.payoff_quote_cents
    );
}

#[test]
fn bug_c1_c2_extra_payment_then_modify_certifies_and_handover_exact() {
    let base = json!({
        "id": "L", "name": "L", "startDate": "2025-07-29", "principalCents": 270_000,
        "annualRatePct": 12.18, "termMonths": 12, "contractPaymentCents": 24_012,
        "billingModel": "AMORTIZED", "convention": "THIRTY_360_US",
        "roundingMode": "ROUND_HALF_UP", "allocationStrategy": "FIFO",
        "changes": [{"id": "md", "type": "MODIFY", "effectiveDate": "2025-10-12", "firstDueDate": "2025-11-29", "payments": 9}]
    });
    let extra = [json!({"id": "ep", "effectiveDate": "2025-09-06", "amountCents": 50_000})];
    let deps = pay_bills_until(&base, &extra, "2025-11-11");
    let mut whole = base;
    whole["deposits"] = json!(deps);
    let second = hand_over_value(&whole, "2025-10-09");

    for check_day in ["2025-10-12", "2025-11-11"] {
        let (w_in, w_rep) = eval_cert(&whole, check_day);
        let (_, s_rep) = eval_cert(&second, check_day);
        assert_eq!(
            s_rep.summary.remaining_principal_cents, w_rep.summary.remaining_principal_cents,
            "remainingPrincipal mismatch on {check_day}"
        );
        assert_eq!(
            s_rep.summary.payoff_quote_cents, w_rep.summary.payoff_quote_cents,
            "payoff mismatch on {check_day}"
        );
        assert_eq!(
            s_rep.summary.accrued_interest_to_snapshot_cents, w_rep.summary.accrued_interest_to_snapshot_cents,
            "accruedInterest mismatch on {check_day}"
        );
        if check_day == "2025-11-11" {
            // Tamper killer: dropping post-MODIFY bill #4 interest below released floor must fail cert.
            let mut tampered = w_rep;
            if let Some(fb) = tampered.bills.iter_mut().find(|b| b.period_start == "2025-10-12") {
                fb.scheduled_interest_cents = 100;
            }
            let cert_t = verify_servicing_report_invariants(&w_in, &tampered).expect("cert ok");
            assert_ne!(cert_t.status, "CERTIFIED", "tampered post-MODIFY interest must fail cert");
        }
    }
}

#[test]
fn bug_d_temp_scra_until_bound_and_carried_handoff_parity() {
    type TempScraCase = (
        &'static str,
        &'static str,
        Value,
        &'static str,
        &'static str,
        Option<i64>,
        &'static [&'static str],
    );
    let cases: [TempScraCase; 6] = [
        (
            "AMORTIZED",
            "ACTUAL_365",
            json!([{"id": "T1", "type": "RATE", "effectiveDate": "2026-03-01", "annualRatePct": 6, "until": "2026-06-01", "payment": "REDUCE_BY_INTEREST_SAVED"}]),
            "2026-05-10",
            "2026-05-19",
            Some(88_849),
            &["2026-06-01", "2026-07-01", "2026-08-01", "2026-09-20"],
        ),
        (
            "MONTHLY_ON_BALANCE",
            "THIRTY_360",
            json!([{"id": "T1", "type": "RATE", "effectiveDate": "2026-04-10", "annualRatePct": 6, "until": "2026-08-15", "payment": "REDUCE_BY_INTEREST_SAVED"}]),
            "2026-05-01",
            "2026-05-06",
            Some(88_849),
            &["2026-06-01", "2026-07-01", "2026-08-01", "2026-09-20"],
        ),
        (
            "AMORTIZED",
            "THIRTY_360",
            json!([
                {"id": "T1", "type": "RATE", "effectiveDate": "2026-04-10", "annualRatePct": 6, "until": "2026-06-01", "payment": "REDUCE_BY_INTEREST_SAVED"},
                {"id": "S1", "type": "SKIP", "effectiveDate": "2026-04-12", "dueDate": "2026-05-01", "interest": "NEXT_BILL"}
            ]),
            "2026-04-20",
            "2026-04-29",
            None,
            &["2026-05-20", "2026-06-10", "2026-07-10", "2026-08-20"],
        ),
        (
            "AMORTIZED",
            "THIRTY_360",
            json!([
                {"id": "T1", "type": "RATE", "effectiveDate": "2026-03-01", "annualRatePct": 6, "until": "2026-06-01", "payment": "REDUCE_BY_INTEREST_SAVED"},
                {"id": "PM", "type": "PAYMENT", "effectiveDate": "2026-04-12", "paymentCents": 60_000, "firstDueDate": "2026-05-01", "lastDueDate": "2026-07-01"}
            ]),
            "2026-04-20",
            "2026-04-25",
            None,
            &["2026-05-20", "2026-06-10", "2026-07-10", "2026-08-20"],
        ),
        (
            "DAILY_SIMPLE_INTEREST",
            "ACTUAL_365",
            json!([
                {"id": "T1", "type": "RATE", "effectiveDate": "2026-04-10", "annualRatePct": 6, "until": "2026-07-01", "payment": "REDUCE_BY_INTEREST_SAVED"},
                {"id": "PM", "type": "PAYMENT", "effectiveDate": "2026-04-12", "paymentCents": 60_000, "firstDueDate": "2026-05-01", "lastDueDate": "2026-07-01"}
            ]),
            "2026-04-20",
            "2026-04-29",
            None,
            &["2026-05-20", "2026-06-10", "2026-07-10", "2026-08-20"],
        ),
        (
            "MONTHLY_ON_BALANCE",
            "THIRTY_360",
            json!([
                {"id": "T1", "type": "RATE", "effectiveDate": "2026-03-01", "annualRatePct": 6, "until": "2026-08-15", "payment": "REDUCE_BY_INTEREST_SAVED"},
                {"id": "PM", "type": "PAYMENT", "effectiveDate": "2026-04-12", "paymentCents": 60_000, "firstDueDate": "2026-05-01", "lastDueDate": "2026-07-01"}
            ]),
            "2026-05-01",
            "2026-05-10",
            None,
            &["2026-06-01", "2026-07-01", "2026-08-15", "2026-09-20"],
        ),
    ];

    for (model, conv, changes, h1_day, h2_day, ex_amt, days) in cases {
        let base = json!({
            "id": "L", "name": "L", "startDate": "2026-01-01", "principalCents": 1_000_000,
            "annualRatePct": 12, "termMonths": 12, "contractPaymentCents": 88_849,
            "billingModel": model, "convention": conv,
            "roundingMode": "ROUND_HALF_UP", "allocationStrategy": "FIFO",
            "changes": changes
        });
        let extra: Vec<Value> = ex_amt
            .into_iter()
            .map(|a| json!({"id": "EX", "effectiveDate": "2026-04-14", "amountCents": a}))
            .collect();
        let deps = pay_bills_until(&base, &extra, "2026-10-30");
        let mut loan = base;
        loan["deposits"] = json!(deps);
        let h1 = hand_over_value(&loan, h1_day);
        let h2 = hand_over_value(&h1, h2_day);

        let (_, one_h2) = eval_cert(&loan, h2_day);
        let (_, h2_h2) = eval_cert(&h2, h2_day);
        let one_fut: Vec<_> = one_h2
            .bills
            .iter()
            .filter(|b| b.due_date.as_str() > h2_day && b.remaining_due_cents > 0)
            .map(|b| (b.due_date.clone(), b.total_due_cents))
            .collect();
        let h2_fut: Vec<_> = h2_h2
            .bills
            .iter()
            .filter(|b| b.due_date.as_str() > h2_day && b.remaining_due_cents > 0)
            .map(|b| (b.due_date.clone(), b.total_due_cents))
            .collect();
        assert_eq!(one_fut.len(), h2_fut.len(), "{model}/{conv} bill count mismatch");
        for (a, b) in one_fut.iter().zip(h2_fut.iter()) {
            assert_eq!(a.0, b.0, "{model}/{conv} due date mismatch");
            assert!(
                (a.1 - b.1).abs() <= 2,
                "{model}/{conv} bill {} mismatch: one={}¢ vs h2={}¢",
                a.0, a.1, b.1
            );
        }
        for &d in days {
            let (_, r_one) = eval_cert(&loan, d);
            let (_, r_h2) = eval_cert(&h2, d);
            assert!(
                (r_one.summary.payoff_quote_cents - r_h2.summary.payoff_quote_cents).abs() <= 2,
                "{model}/{conv} payoff mismatch on {d}: one={}¢ vs h2={}¢",
                r_one.summary.payoff_quote_cents,
                r_h2.summary.payoff_quote_cents
            );
            assert_eq!(
                r_one.highlights.days_past_due, r_h2.highlights.days_past_due,
                "{model}/{conv} DPD mismatch on {d}"
            );
        }
    }
}

#[test]
fn fixed_monthly_zero_rate_and_date_to_iso_fast_path_parity() {
    // 1. Zero-rate i128 fast path matches BigUint half-even division across edge principals and terms.
    let zero_principals = [1i64, 2, 3, 5, 7, 100, 101, 100_001, 999_999, MAX_MONETARY_CENTS];
    let zero_terms = [1u32, 2, 3, 4, 6, 7, 12, 360, 480];
    for p in zero_principals {
        for n in zero_terms {
            let fast = try_level_payment_cents_millionths(p, 0, n).expect("zero-rate fast path ok");
            let exact = half_even_big(&BigUint::from_u64(p as u64), &BigUint::from_u64(n as u64))
                .to_i64()
                .expect("BigUint fits i64");
            assert_eq!(fast, exact, "zero-rate mismatch for p={p}, n={n}");
        }
    }

    // 2. Term 1 and 2 closed-form i128 fast paths match exact BigUint annuity formula.
    let rates = [1i64, 100, 119_870, 1_200_000, 10_000_000];
    for p in [1i64, 100, 101, 500, 1_000, 1_000_000] {
        for r in rates {
            for t in [1u32, 2] {
                let fast = try_level_payment_cents_millionths(p, r, t).expect("term 1/2 fast path ok");
                let pb = BigUint::from_u64(p as u64);
                let rn = BigUint::from_u64(r as u64);
                let rd = BigUint::from_u64(12_000_000);
                let growth = rd.add(&rn).pow(t);
                let base_pow = rd.pow(t);
                let num = pb.mul(&rn).mul(&growth);
                let den = rd.mul(&growth.sub(&base_pow));
                let exact = half_even_big(&num, &den).to_i64().expect("BigUint fits i64");
                assert_eq!(fast, exact, "term={t} annuity mismatch for p={p}, r={r}");
            }
        }
    }

    // 3. Conservation check across symbolic Kani corner values.
    let start = Ymd::new(2025, 1, 1).unwrap();
    for p in [100i64, 101, 500, 1_000] {
        for bps in [0i64, 1, 599, 1_200] {
            for term in [1u32, 2] {
                assert!(
                    verify_fixed_schedule_conservation(start, p, bps, term),
                    "conservation failed for p={p}, bps={bps}, term={term}"
                );
            }
        }
    }

    // 4. Loop-free Ymd::to_iso fast path (and fallback outside 0..=9999) matches format!().
    let dates = [
        (0, 1, 1),
        (9, 9, 9),
        (99, 12, 31),
        (999, 2, 28),
        (2000, 2, 29),
        (2025, 1, 1),
        (9999, 12, 31),
        (-1, 1, 1),
        (10000, 1, 1),
    ];
    for (y, m, d) in dates {
        let ymd = Ymd { year: y, month: m, day: d };
        assert_eq!(ymd.to_iso(), format!("{:04}-{:02}-{:02}", y, m, d));
    }
}
