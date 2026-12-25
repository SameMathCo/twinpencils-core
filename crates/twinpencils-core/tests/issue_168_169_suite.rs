//! Regression, negative, and tamper-killer suite for Issues #168 and #169:
//! - #168: Mid-month `closingSnapshot -> opening` handoffs across all 3 models, including:
//!   - MOB paid-ahead future bills
//!   - DSI/MOB extra principal with open bill
//!   - AMORTIZED paid-ahead & unapplied interest credit taken off once
//!   - AMORTIZED advances (mid-month and on due date)
//!   - MOB `currentPeriodAnnualRatePct` vs AMORTIZED mid-period rate change
//!   - Accrual suspension & handoff on resume day
//!   - DSI `currentPeriodUnpaidInterestCents` with post-handoff `SKIP` (`AT_END`/`WAIVED`)
//!   - AMORTIZED `prepaidFuturePeriods` (including double handoff)
//!   - Negative/boundary validation (`currentPeriodAnnualRatePct`, `prepaidFuturePeriods` > 1200 / bad dates)
//! - #169: `opening.pendingChanges` agreed before handoff (`SKIP`, `PAYMENT`, `TERM`, `RATE Recalculate`),
//!   idempotent deduplication when caller passes the same change ID again, `len > 500` rejection,
//!   and certificate tamper killers.

use serde_json::{json, Value};
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::servicing::{evaluate_servicing_loan, ServicingLoanInput};

const DAILY: &str = "DAILY_SIMPLE_INTEREST";
const MONTHLY: &str = "MONTHLY_ON_BALANCE";
const AMORTIZED: &str = "AMORTIZED";
const MODELS: [&str; 3] = [DAILY, MONTHLY, AMORTIZED];
const DUE: [&str; 6] = [
    "2026-02-01",
    "2026-03-01",
    "2026-04-01",
    "2026-05-01",
    "2026-06-01",
    "2026-07-01",
];

fn pay(id: &str, day: &str, cents: i64) -> Value {
    json!({"id": id, "effectiveDate": day, "amountCents": cents})
}

fn base_loan(model: &str, extra_deposits: Vec<Value>, unpaid: &[&str], extra: Value) -> Value {
    let mut deps: Vec<Value> = DUE
        .iter()
        .filter(|d| !unpaid.contains(d))
        .map(|d| pay(&format!("P{}", d), d, 88_849))
        .collect();
    deps.extend(extra_deposits);
    let mut v = json!({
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
        "deposits": deps,
    });
    if let Some(obj) = extra.as_object() {
        for (k, val) in obj {
            v[k] = val.clone();
        }
    }
    v
}

#[derive(Debug, PartialEq, Eq)]
struct Facts {
    payoff: i64,
    principal: i64,
    past_due: i64,
    days_late: i64,
    last_payment: (Option<String>, Option<i64>),
    next_open_bill: Option<(String, i64)>,
}

fn eval_facts(raw: &Value, day: &str) -> Facts {
    let mut v = raw.clone();
    v["snapshotDate"] = json!(day);
    let input: ServicingLoanInput = serde_json::from_value(v).expect("valid input");
    let rep = evaluate_servicing_loan(&input).expect("eval ok");
    let cert = certify_servicing_loan(&input).expect("cert ok");
    assert_eq!(
        cert.status,
        "CERTIFIED",
        "cert failed on {} for {:?}: {:?}",
        day,
        input.billing_model,
        cert.invariants.iter().filter(|i| !i.passed).collect::<Vec<_>>()
    );
    let next_open_bill = rep
        .bills
        .iter()
        .find(|b| b.due_date.as_str() > day && b.total_due_cents > b.total_paid_cents)
        .map(|b| (b.due_date.clone(), b.total_due_cents));
    Facts {
        payoff: rep.summary.payoff_quote_cents,
        principal: rep.summary.remaining_principal_cents,
        past_due: rep.summary.total_past_due_cents,
        days_late: rep.highlights.days_past_due,
        last_payment: (
            rep.summary.projected_payoff_date,
            rep.summary.projected_final_payment_cents,
        ),
        next_open_bill,
    }
}

fn bill_due_on(raw: &Value, day: &str, due: &str) -> i64 {
    let mut v = raw.clone();
    v["snapshotDate"] = json!(day);
    let input: ServicingLoanInput = serde_json::from_value(v).expect("valid input");
    let rep = evaluate_servicing_loan(&input).expect("eval ok");
    rep.bills
        .iter()
        .find(|b| b.due_date == due)
        .map_or(0, |b| b.total_due_cents)
}

fn handoff(raw: &Value, hand_off: &str, keep_changes: bool) -> Value {
    let mut first = raw.clone();
    first["snapshotDate"] = json!(hand_off);
    let first_inp: ServicingLoanInput = serde_json::from_value(first).unwrap();
    let opening = serde_json::to_value(
        evaluate_servicing_loan(&first_inp)
            .unwrap()
            .closing_snapshot,
    )
    .unwrap();
    let mut second = raw.clone();
    second.as_object_mut().unwrap().remove("contractPaymentCents");
    second["startDate"] = json!(hand_off);
    second["opening"] = opening;
    for list in [
        "deposits",
        "changes",
        "balanceModifications",
        "interestAdjustments",
    ] {
        if !keep_changes && list == "changes" {
            second[list] = json!([]);
            continue;
        }
        if let Some(arr) = second.get(list).and_then(Value::as_array) {
            let kept: Vec<Value> = arr
                .iter()
                .filter(|x| {
                    list == "changes"
                        || x.get("effectiveDate")
                            .and_then(Value::as_str)
                            .is_some_and(|d| d > hand_off)
                })
                .cloned()
                .collect();
            second[list] = Value::Array(kept);
        }
    }
    second
}

#[test]
fn issue_168_all_eight_handoff_cases_and_double_handoff() {
    // 1. MOB paid-ahead future bill preserves exact final bill
    let l1 = base_loan(MONTHLY, vec![pay("ahead", "2026-02-01", 88_849)], &[], json!({}));
    assert_eq!(eval_facts(&l1, "2026-02-15").last_payment, (Some("2027-01-01".into()), Some(87_775)));
    assert_eq!(eval_facts(&handoff(&l1, "2026-02-15", false), "2026-02-15"), eval_facts(&l1, "2026-02-15"));
    assert_eq!(eval_facts(&handoff(&l1, "2026-02-15", false), "2026-04-15"), eval_facts(&l1, "2026-04-15"));

    // 2. DSI & MOB extra principal with open bill
    for (m, last) in [(DAILY, 96_948), (MONTHLY, 96_683)] {
        let l2 = base_loan(
            m,
            vec![json!({"id": "extra", "effectiveDate": "2026-02-10", "amountCents": 80_000, "applyTo": ["PRINCIPAL"]})],
            &DUE[2..],
            json!({}),
        );
        let one = eval_facts(&l2, "2026-04-20");
        assert_eq!(one.last_payment, (Some("2027-01-01".into()), Some(last)));
        assert_eq!(eval_facts(&handoff(&l2, "2026-03-10", false), "2026-04-20"), one);
    }

    // 3. AMORTIZED $11.51 paid ahead taken off payoff once
    let l3 = base_loan(AMORTIZED, vec![pay("ahead", "2026-03-01", 1_151)], &[], json!({}));
    let one3 = eval_facts(&l3, "2026-03-16");
    assert_eq!(one3.payoff, 844_571);
    assert_eq!(eval_facts(&handoff(&l3, "2026-03-16", false), "2026-03-16"), one3);
    assert_eq!(eval_facts(&handoff(&l3, "2026-03-16", false), "2026-03-31"), eval_facts(&l3, "2026-03-31"));

    // 4. AMORTIZED unapplied interest credit taken off once
    let l4 = base_loan(
        AMORTIZED,
        vec![],
        &[],
        json!({"interestAdjustments": [{"id": "cr", "effectiveDate": "2026-02-10", "amountCents": -12_000}]}),
    );
    assert_eq!(eval_facts(&l4, "2026-03-20").payoff, 834_844);
    assert_eq!(eval_facts(&handoff(&l4, "2026-03-20", false), "2026-05-20"), eval_facts(&l4, "2026-05-20"));

    // 5. AMORTIZED advance mid-month & on due date
    let l5 = base_loan(
        AMORTIZED,
        vec![],
        &[],
        json!({"balanceModifications": [{"id": "adv", "effectiveDate": "2026-03-10", "amountCents": 50_000}]}),
    );
    assert_eq!(eval_facts(&l5, "2026-05-01").payoff, 730_696);
    assert_eq!(eval_facts(&handoff(&l5, "2026-03-13", false), "2026-05-20"), eval_facts(&l5, "2026-05-20"));
    let l5_due = base_loan(
        AMORTIZED,
        vec![],
        &[],
        json!({"balanceModifications": [{"id": "adv", "effectiveDate": "2026-03-01", "amountCents": 50_000}]}),
    );
    assert_eq!(eval_facts(&handoff(&l5_due, "2026-03-13", false), "2026-05-20"), eval_facts(&l5_due, "2026-05-20"));

    // 6. Mid-month rate change: MOB next month, AMORTIZED same day
    let l6_mob = base_loan(
        MONTHLY,
        vec![],
        &[],
        json!({"changes": [{"type": "RATE", "id": "r", "effectiveDate": "2026-03-12", "annualRatePct": 18.0, "payment": "KEEP"}]}),
    );
    assert_eq!(eval_facts(&l6_mob, "2026-05-20").payoff, 690_142);
    assert_eq!(eval_facts(&handoff(&l6_mob, "2026-03-20", false), "2026-05-20"), eval_facts(&l6_mob, "2026-05-20"));
    let l6_am = base_loan(
        AMORTIZED,
        vec![],
        &[],
        json!({"changes": [{"type": "RATE", "id": "r", "effectiveDate": "2026-03-12", "annualRatePct": 18.0, "payment": "KEEP"}]}),
    );
    assert_eq!(eval_facts(&l6_am, "2026-05-20").payoff, 692_872);
    assert_eq!(eval_facts(&handoff(&l6_am, "2026-03-20", false), "2026-05-20"), eval_facts(&l6_am, "2026-05-20"));

    // 7. Accrual suspend & resume day handoff
    for m in [MONTHLY, AMORTIZED] {
        let l7 = base_loan(
            m,
            vec![],
            &[],
            json!({"changes": [
                {"type": "ACCRUAL_SUSPEND", "id": "s", "effectiveDate": "2026-02-10"},
                {"type": "ACCRUAL_RESUME", "id": "r", "effectiveDate": "2026-03-12"}
            ]}),
        );
        assert_eq!(eval_facts(&l7, "2026-03-31").payoff, 840_075);
        assert_eq!(eval_facts(&handoff(&l7, "2026-03-12", false), "2026-03-31"), eval_facts(&l7, "2026-03-31"));
    }

    // 8. AMORTIZED prepaidFuturePeriods + double handoff
    let l8 = base_loan(AMORTIZED, vec![pay("ahead", "2026-03-05", 88_849 * 2)], &["2026-04-01", "2026-05-01"], json!({}));
    let first_h = handoff(&l8, "2026-03-15", false);
    let second_h = handoff(&first_h, "2026-03-25", false);
    let one8 = eval_facts(&l8, "2026-04-15");
    assert_eq!(eval_facts(&first_h, "2026-04-15"), one8);
    assert_eq!(eval_facts(&second_h, "2026-04-15"), one8);
    let pp = first_h["opening"]["prepaidFuturePeriods"].as_array().unwrap();
    assert!(!pp.is_empty(), "closingSnapshot must emit prepaidFuturePeriods for AMORTIZED");
}

#[test]
fn issue_168_dsi_current_period_unpaid_interest_skip_after_handoff() {
    for (interest, expected_payoff) in [("AT_END", 774_315), ("WAIVED", 765_900)] {
        let l = base_loan(
            DAILY,
            vec![],
            &["2026-04-01"],
            json!({"changes": [{"type": "SKIP", "id": "k", "effectiveDate": "2026-03-24", "dueDate": "2026-04-01", "interest": interest}]}),
        );
        let one = eval_facts(&l, "2026-05-20");
        assert_eq!(one.payoff, expected_payoff);
        // Hand off on 2026-03-20 (BEFORE the skip is agreed on 2026-03-24)
        let two = handoff(&l, "2026-03-20", true);
        let mut two_with_skip = two.clone();
        two_with_skip["changes"] = json!([{"type": "SKIP", "id": "k", "effectiveDate": "2026-03-24", "dueDate": "2026-04-01", "interest": interest}]);
        assert_eq!(eval_facts(&two_with_skip, "2026-05-20"), one);
    }
}

#[test]
fn issue_169_pending_changes_all_models_and_idempotency() {
    for model in MODELS {
        let cases: Vec<(Value, &str, i64)> = vec![
            (
                json!({"type": "SKIP", "id": "agreed", "effectiveDate": "2026-03-24", "dueDate": "2026-04-01", "interest": "AT_END"}),
                "2026-05-20",
                774_315,
            ),
            (
                json!({"type": "SKIP", "id": "agreed", "effectiveDate": "2026-03-24", "dueDate": "2026-04-01", "interest": "WAIVED"}),
                "2026-05-20",
                765_900,
            ),
        ];
        for (chg, day, expected_po) in cases {
            let l = base_loan(model, vec![], &["2026-04-01"], json!({"changes": [chg]}));
            let one = eval_facts(&l, day);
            assert_eq!(one.payoff, expected_po);
            assert_eq!(bill_due_on(&l, day, "2026-04-01"), 0);
            let s_clean = handoff(&l, "2026-03-27", false);
            let s_dup = handoff(&l, "2026-03-27", true);
            assert_eq!(eval_facts(&s_clean, day), one, "model={} pending change dropped", model);
            assert_eq!(eval_facts(&s_dup, day), one, "model={} duplicate change applied twice", model);
        }

        // Pending TERM RECALCULATE
        let term_l = base_loan(
            model,
            vec![pay("apr", "2026-04-01", 88_849), pay("may", "2026-05-01", 54_892)],
            &["2026-04-01", "2026-05-01", "2026-06-01", "2026-07-01"],
            json!({"changes": [{"type": "TERM", "id": "agreed", "effectiveDate": "2026-03-24", "addPayments": 6, "payment": "RECALCULATE", "firstDueDate": "2026-05-01"}]}),
        );
        let one_t = eval_facts(&term_l, "2026-05-20");
        assert_eq!(bill_due_on(&term_l, "2026-05-20", "2026-05-01"), 54_892);
        assert_eq!(one_t.last_payment, (Some("2027-07-01".into()), Some(54_890)));
        assert_eq!(eval_facts(&handoff(&term_l, "2026-03-27", false), "2026-05-20"), one_t);
        assert_eq!(eval_facts(&handoff(&term_l, "2026-03-27", true), "2026-05-20"), one_t);

        // Pending RATE RECALCULATE with future firstDueDate
        let rate_l = base_loan(
            model,
            vec![],
            &["2026-04-01", "2026-05-01", "2026-06-01", "2026-07-01"],
            json!({"changes": [{"type": "RATE", "id": "rp", "effectiveDate": "2026-03-24", "annualRatePct": 6.0, "payment": "RECALCULATE", "firstDueDate": "2026-05-01"}]}),
        );
        let one_r = eval_facts(&rate_l, "2026-05-20");
        assert_eq!(eval_facts(&handoff(&rate_l, "2026-03-27", false), "2026-05-20"), one_r);
        assert_eq!(eval_facts(&handoff(&rate_l, "2026-03-27", true), "2026-05-20"), one_r);
    }
}

#[test]
fn issue_168_169_negative_validation_and_tamper_killer() {
    // Invalid currentPeriodAnnualRatePct
    let mut bad_rate = base_loan(MONTHLY, vec![], &[], json!({}));
    bad_rate["startDate"] = json!("2026-03-15");
    bad_rate["snapshotDate"] = json!("2026-04-15");
    bad_rate["opening"] = json!({
        "asOf": "2026-03-15",
        "principalCents": 800_000,
        "paymentsLeft": 10,
        "nextDueDate": "2026-04-01",
        "currentPeriodAnnualRatePct": -5.0
    });
    assert!(evaluate_servicing_loan(&serde_json::from_value(bad_rate).unwrap()).is_err());

    // prepaidFuturePeriods > 1200 and periodStart >= dueDate
    let mut bad_pp = base_loan(AMORTIZED, vec![], &[], json!({}));
    bad_pp["startDate"] = json!("2026-03-15");
    bad_pp["snapshotDate"] = json!("2026-04-15");
    bad_pp["opening"] = json!({
        "asOf": "2026-03-15",
        "principalCents": 800_000,
        "paymentsLeft": 10,
        "nextDueDate": "2026-04-01",
        "prepaidFuturePeriods": [{"periodStart": "2026-05-01", "dueDate": "2026-04-01", "openingBalanceCents": 800_000, "paidInterestCents": 100}]
    });
    assert!(evaluate_servicing_loan(&serde_json::from_value(bad_pp.clone()).unwrap()).is_err());
    let many_pp: Vec<Value> = (0..1201)
        .map(|_| json!({"periodStart": "2026-04-01", "dueDate": "2026-05-01", "openingBalanceCents": 1000, "paidInterestCents": 10}))
        .collect();
    bad_pp["opening"]["prepaidFuturePeriods"] = Value::Array(many_pp);
    assert!(evaluate_servicing_loan(&serde_json::from_value(bad_pp).unwrap()).is_err());

    // pendingChanges > 500
    let mut bad_pc = base_loan(AMORTIZED, vec![], &[], json!({}));
    bad_pc["startDate"] = json!("2026-03-15");
    bad_pc["snapshotDate"] = json!("2026-04-15");
    let many_pc: Vec<Value> = (0..501)
        .map(|i| json!({"type": "SKIP", "id": format!("s{}", i), "effectiveDate": "2026-03-14", "dueDate": "2026-04-01"}))
        .collect();
    bad_pc["opening"] = json!({
        "asOf": "2026-03-15",
        "principalCents": 800_000,
        "paymentsLeft": 10,
        "nextDueDate": "2026-04-01",
        "pendingChanges": many_pc
    });
    assert!(evaluate_servicing_loan(&serde_json::from_value(bad_pc).unwrap()).is_err());

    // Tamper killer: dropping pending skip effect in report fails certify verification
    let skip_l = base_loan(
        AMORTIZED,
        vec![],
        &["2026-04-01"],
        json!({"changes": [{"type": "SKIP", "id": "agreed", "effectiveDate": "2026-03-24", "dueDate": "2026-04-01", "interest": "AT_END"}]}),
    );
    let handed = handoff(&skip_l, "2026-03-27", false);
    let mut h_val = handed;
    h_val["snapshotDate"] = json!("2026-05-20");
    let h_inp: ServicingLoanInput = serde_json::from_value(h_val).unwrap();
    let mut rep = evaluate_servicing_loan(&h_inp).unwrap();
    assert_eq!(verify_servicing_report_invariants(&h_inp, &rep).unwrap().status, "CERTIFIED");
    rep.summary.payoff_quote_cents += 100;
    assert_eq!(verify_servicing_report_invariants(&h_inp, &rep).unwrap().status, "INVARIANT_FAILED");
}
