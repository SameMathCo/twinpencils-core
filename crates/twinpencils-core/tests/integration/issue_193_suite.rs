//! Regression, residual NEXT_BILL, SKIP+TERM/RATE, negative, and tamper-killer suite for Issue #193:
//! Hand-over with a pending SKIP and extra/late money across all 3 billing models.

use serde_json::{json, Value};
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::servicing::{evaluate_servicing_loan, ServicingLoanInput};

const MODELS: [&str; 3] = ["DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE", "AMORTIZED"];

fn base_loan(model: &str, deposits: Vec<Value>, changes: Vec<Value>) -> Value {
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

fn pay(id: &str, day: &str, amount_cents: i64) -> Value {
    json!({"id": id, "effectiveDate": day, "amountCents": amount_cents})
}

fn skip(interest: &str, due_date: &str, id: &str, extend_term: bool) -> Value {
    json!({
        "id": id,
        "effectiveDate": "2026-02-20",
        "type": "SKIP",
        "dueDate": due_date,
        "interest": interest,
        "extendTerm": extend_term,
    })
}

fn eval_json(loan: &Value, snapshot_date: &str) -> (ServicingLoanInput, twinpencils_core::servicing::ServicingEvaluationReport) {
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

fn hand_over(loan: &Value, day: &str, keep_changes: bool) -> Value {
    let (_, rep) = eval_json(loan, day);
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
        "termMonths": rep.closing_snapshot.payments_left,
        "opening": snap,
    });
    if let Some(rp) = rep.closing_snapshot.regular_payment_cents {
        next["contractPaymentCents"] = json!(rp);
    }
    if let Some(pf) = rep.closing_snapshot.payment_frequency {
        next["paymentFrequency"] = serde_json::to_value(pf).unwrap();
    }
    next["annualRatePct"] = loan["annualRatePct"].clone();
    if keep_changes {
        next["changes"] = loan["changes"].clone();
    }
    if let Some(deps) = loan["deposits"].as_array() {
        let later: Vec<Value> = deps
            .iter()
            .filter(|d| d["effectiveDate"].as_str().is_some_and(|s| s > day))
            .cloned()
            .collect();
        if !later.is_empty() {
            next["deposits"] = Value::Array(later);
        }
    }
    next
}

fn open_bills(rep: &twinpencils_core::servicing::ServicingEvaluationReport) -> Vec<(String, i64)> {
    rep.bills
        .iter()
        .filter(|b| b.remaining_due_cents > 0)
        .map(|b| (b.due_date.clone(), b.remaining_due_cents))
        .collect()
}

fn assert_same(one: &Value, next: &Value, from: &str, label: &str) {
    let days = [
        "2026-03-20",
        "2026-03-31",
        "2026-04-01",
        "2026-04-10",
        "2026-04-20",
        "2026-05-01",
        "2026-06-10",
        "2026-07-15",
    ];
    let (_, r1) = eval_json(one, from);
    let (_, r2) = eval_json(next, from);
    let o1: Vec<_> = open_bills(&r1).into_iter().take(4).collect();
    let o2: Vec<_> = open_bills(&r2).into_iter().take(4).collect();
    assert_eq!(o2, o1, "{label}: open bills differ on {from}");
    for d in days.into_iter().filter(|&d| d >= from) {
        let (_, a) = eval_json(one, d);
        let (_, b) = eval_json(next, d);
        assert!(
            (a.summary.payoff_quote_cents - b.summary.payoff_quote_cents).abs() <= 1,
            "{label} on {d}: payoff {} vs {}",
            b.summary.payoff_quote_cents,
            a.summary.payoff_quote_cents
        );
        assert_eq!(
            b.summary.total_past_due_cents, a.summary.total_past_due_cents,
            "{label} on {d}: past due differs"
        );
    }
}

#[test]
fn issue_193_hand_worked_cases_and_idempotent_handoff() {
    for model in MODELS {
        let paid = |extra: i64| vec![pay("F", "2026-02-01", 88_849), pay("M", "2026-03-01", 88_849), pay("E", "2026-03-12", extra)];

        // WAIVED: $500 extra, handed over Mar 20 -> $7,915.14 owed on Mar 20, Mar 31, Apr 1
        let waived = base_loan(model, paid(50_000), vec![skip("WAIVED", "2026-04-01", "S", false)]);
        let w_next = hand_over(&waived, "2026-03-20", false);
        let w_dup = hand_over(&waived, "2026-03-20", true);
        for d in ["2026-03-20", "2026-03-31", "2026-04-01"] {
            assert_eq!(eval_json(&w_next, d).1.summary.payoff_quote_cents, 791_514, "{model} {d}");
            assert_eq!(eval_json(&w_dup, d).1.summary.payoff_quote_cents, 791_514, "{model} dup {d}");
        }

        // AT_END: May paid ahead on Mar 12 -> nothing past due May 20, next bill June 1 $888.49
        let at_end = base_loan(model, paid(88_849), vec![skip("AT_END", "2026-04-01", "S", false)]);
        let ae_next = hand_over(&at_end, "2026-03-20", false);
        let (_, r_may) = eval_json(&ae_next, "2026-05-20");
        assert_eq!(r_may.summary.total_past_due_cents, 0, "{model} May past due");
        assert_eq!(open_bills(&r_may)[0], ("2026-06-01".into(), 88_849), "{model} next bill");

        // Consecutive skips: NEXT_BILL + NEXT_PAYMENTS handed over Apr 1 -> June asks $972.64
        let two = base_loan(
            model,
            vec![pay("F", "2026-02-01", 88_849), pay("M", "2026-03-01", 88_849)],
            vec![
                skip("NEXT_BILL", "2026-04-01", "S1", false),
                skip("NEXT_PAYMENTS", "2026-05-01", "S2", false),
            ],
        );
        let two_next = hand_over(&two, "2026-04-01", false);
        assert_eq!(open_bills(&eval_json(&two_next, "2026-04-01").1)[0], ("2026-06-01".into(), 97_264), "{model}");

        // Double hand-off with $1,000 extra
        for rule in ["NEXT_PAYMENTS", "NEXT_BILL", "AT_END", "WAIVED"] {
            let one = base_loan(model, paid(100_000), vec![skip(rule, "2026-04-01", "S", true)]);
            let h1 = hand_over(&one, "2026-03-20", false);
            let h2 = hand_over(&h1, "2026-04-10", false);
            assert_same(&one, &h2, "2026-04-10", &format!("{model} {rule} double hand-off"));
        }

        // Two skips in a row (NEXT_BILL + AT_END / WAIVED) with extra money handed over mid-second-skip
        for second in ["AT_END", "WAIVED"] {
            let one = base_loan(
                model,
                paid(100_000),
                vec![
                    skip("NEXT_BILL", "2026-04-01", "S1", false),
                    skip(second, "2026-05-01", "S2", false),
                ],
            );
            let next = hand_over(&one, "2026-04-10", false);
            assert_same(&one, &next, "2026-04-10", &format!("{model} NEXT_BILL+{second} extra"));
        }
    }

    // DSI late payment: March 1 paid March 15, handed over March 10 -> April 1 payoff $8,503.01
    let dsi_late = base_loan(
        "DAILY_SIMPLE_INTEREST",
        vec![pay("F", "2026-02-01", 88_849), pay("M", "2026-03-15", 88_849)],
        vec![skip("AT_END", "2026-04-01", "S", false)],
    );
    let h_late = hand_over(&dsi_late, "2026-03-10", false);
    assert_eq!(eval_json(&h_late, "2026-04-01").1.summary.payoff_quote_cents, 850_301);
}

#[test]
fn issue_193_residual_next_bill_modify_and_pending_term_rate() {
    for model in MODELS {
        // Residual NEXT_BILL: late March 1 (partially unpaid before skip)
        let late_nb = base_loan(
            model,
            vec![pay("F", "2026-02-01", 88_849), pay("M", "2026-03-15", 88_849)],
            vec![skip("NEXT_BILL", "2026-04-01", "S", false)],
        );
        assert_same(&late_nb, &hand_over(&late_nb, "2026-03-10", false), "2026-03-10", &format!("{model} late NEXT_BILL"));

        // Residual NEXT_BILL: April & June skipped with $500 extra
        let two_gap = base_loan(
            model,
            vec![pay("F", "2026-02-01", 88_849), pay("M", "2026-03-01", 88_849), pay("E", "2026-03-12", 50_000)],
            vec![skip("NEXT_BILL", "2026-04-01", "S1", false), skip("NEXT_BILL", "2026-06-01", "S2", false)],
        );
        assert_same(&two_gap, &hand_over(&two_gap, "2026-04-10", false), "2026-04-10", &format!("{model} Apr+Jun NEXT_BILL"));

        // MODIFY before SKIP (NEXT_BILL)
        let mod_skip = base_loan(
            model,
            vec![pay("F", "2026-02-01", 88_849), pay("M", "2026-03-01", 88_849), pay("E", "2026-03-22", 50_000)],
            vec![
                json!({"id": "M1", "effectiveDate": "2026-03-10", "type": "MODIFY", "firstDueDate": "2026-04-01", "payments": 10}),
                json!({"id": "S1", "effectiveDate": "2026-03-15", "type": "SKIP", "dueDate": "2026-05-01", "interest": "NEXT_BILL"}),
            ],
        );
        let h_ms = hand_over(&mod_skip, "2026-03-25", false);
        assert_same(&mod_skip, &h_ms, "2026-03-25", &format!("{model} MODIFY+SKIP NEXT_BILL"));

        // Pending SKIP + pending TERM (normal skip + skip targeting TERM-added bill)
        let skip_and_term = base_loan(
            model,
            vec![pay("F", "2026-02-01", 88_849), pay("M", "2026-03-01", 88_849), pay("E", "2026-03-12", 100_000)],
            vec![
                skip("NEXT_BILL", "2026-04-01", "S1", false),
                json!({"id": "T1", "effectiveDate": "2026-03-15", "type": "TERM", "addPayments": 3, "payment": "RECALCULATE", "firstDueDate": "2026-05-01"}),
            ],
        );
        assert_same(&skip_and_term, &hand_over(&skip_and_term, "2026-03-20", false), "2026-03-20", &format!("{model} SKIP+TERM"));

        let skip_on_term_bill = base_loan(
            model,
            vec![pay("F", "2026-02-01", 88_849), pay("M", "2026-03-01", 88_849)],
            vec![
                json!({"id": "T1", "effectiveDate": "2026-03-10", "type": "TERM", "addPayments": 2, "payment": "RECALCULATE", "firstDueDate": "2026-05-01"}),
                json!({"id": "S_EXT", "effectiveDate": "2026-03-15", "type": "SKIP", "dueDate": "2027-02-01", "interest": "AT_END"}),
            ],
        );
        assert_same(&skip_on_term_bill, &hand_over(&skip_on_term_bill, "2026-03-20", false), "2026-03-20", &format!("{model} SKIP on TERM bill"));

        // Pending SKIP + pending RATE RECALCULATE agreed before extra money
        let skip_and_rate = base_loan(
            model,
            vec![pay("F", "2026-02-01", 88_849), pay("M", "2026-03-01", 88_849), pay("E", "2026-03-12", 100_000)],
            vec![
                skip("AT_END", "2026-04-01", "S1", false),
                json!({"id": "R1", "effectiveDate": "2026-02-20", "type": "RATE", "annualRatePct": 6.0, "payment": "RECALCULATE", "firstDueDate": "2026-05-01"}),
            ],
        );
        assert_same(&skip_and_rate, &hand_over(&skip_and_rate, "2026-03-20", false), "2026-03-20", &format!("{model} SKIP+RATE pre-deposit"));

        // Post-deposit pending RATE RECALCULATE: handoff succeeds, matches payoff/pastDue/steady payment & certifies
        let skip_and_rate_post = base_loan(
            model,
            vec![pay("F", "2026-02-01", 88_849), pay("M", "2026-03-01", 88_849), pay("E", "2026-03-12", 100_000)],
            vec![
                skip("AT_END", "2026-04-01", "S1", false),
                json!({"id": "R1", "effectiveDate": "2026-03-15", "type": "RATE", "annualRatePct": 6.0, "payment": "RECALCULATE", "firstDueDate": "2026-05-01"}),
            ],
        );
        let h_srp = hand_over(&skip_and_rate_post, "2026-03-20", false);
        for d in ["2026-03-20", "2026-04-10", "2026-06-10", "2026-07-15"] {
            let (_, r1) = eval_json(&skip_and_rate_post, d);
            let (_, r2) = eval_json(&h_srp, d);
            assert!((r1.summary.payoff_quote_cents - r2.summary.payoff_quote_cents).abs() <= 1, "{model} SKIP+RATE post-deposit payoff {d}");
            if d < "2026-06-01" {
                assert_eq!(r2.summary.total_past_due_cents, r1.summary.total_past_due_cents, "{model} SKIP+RATE post-deposit pastDue {d}");
            }
        }
        let steady_1 = eval_json(&skip_and_rate_post, "2026-03-20").1.bills.into_iter().find(|b| b.due_date == "2026-07-01").map(|b| b.remaining_due_cents);
        let steady_2 = eval_json(&h_srp, "2026-03-20").1.bills.into_iter().find(|b| b.due_date == "2026-07-01").map(|b| b.remaining_due_cents);
        assert_eq!(steady_2, steady_1, "{model} SKIP+RATE post-deposit steady 2026-07-01 payment");
    }
}

#[test]
fn issue_193_negative_caller_override_and_tamper_killers() {
    // Negative: caller overrides pending SKIP id with effectiveDate > opening.asOf when bill is paid by paidAheadCents -> SKIP_ALREADY_PAID
    let one = base_loan(
        "DAILY_SIMPLE_INTEREST",
        vec![pay("F", "2026-02-01", 88_849), pay("M", "2026-03-01", 88_849), pay("E", "2026-03-12", 100_000)],
        vec![skip("AT_END", "2026-04-01", "S", false)],
    );
    let mut ov = hand_over(&one, "2026-03-20", false);
    ov["changes"] = json!([{"id": "S", "effectiveDate": "2026-03-25", "type": "SKIP", "dueDate": "2026-04-01", "interest": "AT_END"}]);
    let (_, rep_ov) = eval_json(&ov, "2026-04-10");
    assert!(
        rep_ov.warnings.iter().any(|w| w.code == "SKIP_ALREADY_PAID" && w.id.as_deref() == Some("S")),
        "caller override after asOf must still probe SKIP_ALREADY_PAID, got warnings: {:?}",
        rep_ov.warnings
    );

    // Tamper killer 1: advancing closingSnapshot.nextDueDate past pending SKIP dueDate fails INVARIANT_FAILED
    let (inp, mut rep) = eval_json(&one, "2026-03-20");
    assert_eq!(verify_servicing_report_invariants(&inp, &rep).unwrap().status, "CERTIFIED");
    rep.closing_snapshot.next_due_date = "2026-05-01".into();
    let bad1 = verify_servicing_report_invariants(&inp, &rep).unwrap();
    assert_eq!(bad1.invariants.len(), 7);
    assert_eq!(bad1.status, "INVARIANT_FAILED");

    // Tamper killer 2: mutating closingSnapshot.unpaidInterestCents / nextBillDeferredInterestCents on DSI/MOB fails INVARIANT_FAILED
    for model in ["DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE"] {
        let nb_loan = base_loan(
            model,
            vec![pay("F", "2026-02-01", 88_849), pay("M", "2026-03-01", 88_849), pay("E", "2026-03-12", 50_000)],
            vec![skip("NEXT_BILL", "2026-04-01", "S", false)],
        );
        let (inp_m, mut rep_m) = eval_json(&nb_loan, "2026-04-10");
        assert_eq!(verify_servicing_report_invariants(&inp_m, &rep_m).unwrap().status, "CERTIFIED");
        rep_m.closing_snapshot.unpaid_interest_cents += 100;
        let bad2 = verify_servicing_report_invariants(&inp_m, &rep_m).unwrap();
        assert_eq!(bad2.invariants.len(), 7);
        assert_eq!(bad2.status, "INVARIANT_FAILED", "{model} unpaid tamper must fail");

        let mut rep_m2 = eval_json(&nb_loan, "2026-04-10").1;
        assert!(
            rep_m2.closing_snapshot.next_bill_deferred_interest_cents > 0,
            "{model} expected positive nextBillDeferredInterestCents before tampering"
        );
        rep_m2.closing_snapshot.next_bill_deferred_interest_cents = 0;
        let bad3 = verify_servicing_report_invariants(&inp_m, &rep_m2).unwrap();
        assert_eq!(bad3.invariants.len(), 7);
        assert_eq!(bad3.status, "INVARIANT_FAILED", "{model} nextBill tamper must fail");
    }
}
