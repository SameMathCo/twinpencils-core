//! Regression & invariant suite for Issue #163:
//! 1. Forward cash refund reverses the last thing the money did (held overpayment -> own on-top
//!    principal -> other excessToPrincipal -> bills not yet due last-first -> own bills backwards ->
//!    other bills backwards -> outside bills/fees).
//! 2. AMORTIZED: refunding early payments or extra principal that no rebuild absorbed adds zero
//!    phantom interest; only principal absorbed by a rebuild (e.g. RATE RECALCULATE) earns interest again.
//! 3. ALL_DUE_BILLS refunds decrement cumulative installment cash and honor reopen due-date floor.
//! 4. Tamper killers prove `certify_servicing_loan` fails closed on both false past-due and phantom
//!    AMORTIZED refund interest.

use serde_json::{json, Value};
use twinpencils_core::date::Ymd;
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::servicing::{evaluate_servicing_loan, BillPaymentSlice, ServicingLoanInput};

const MODELS: [&str; 3] = ["DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE", "AMORTIZED"];
const AMORTIZED: &str = "AMORTIZED";
const BILL: i64 = 88_849;

fn pay(id: &str, day: &str, cents: i64) -> Value {
    json!({"id": id, "effectiveDate": day, "amountCents": cents})
}

fn sent_back(mut deposit: Value, day: &str, cents: i64) -> Value {
    deposit["refunds"] = json!([{"id": "back", "effectiveDate": day, "amountCents": cents}]);
    deposit
}

struct Look {
    past_due: i64,
    days_late: i64,
    left: Vec<i64>,
    owed: i64,
}

fn build_input(model: &str, snapshot: &str, deposits: &[Value], more: Value) -> ServicingLoanInput {
    let mut input = json!({
        "id": "early",
        "name": "early",
        "startDate": "2026-01-01",
        "snapshotDate": snapshot,
        "principalCents": 1_000_000,
        "annualRateBps": 1200,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "contractPaymentCents": BILL,
        "billingModel": model,
        "convention": "THIRTY_360",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "deposits": deposits,
    });
    for (k, v) in more.as_object().unwrap() {
        input[k] = v.clone();
    }
    serde_json::from_value(input).unwrap()
}

fn look(model: &str, snapshot: &str, deposits: &[Value], more: Value) -> Look {
    let input = build_input(model, snapshot, deposits, more);
    let r = serde_json::to_value(evaluate_servicing_loan(&input).unwrap()).unwrap();
    Look {
        past_due: r["summary"]["totalPastDueCents"].as_i64().unwrap(),
        days_late: r["highlights"]["daysPastDue"].as_i64().unwrap(),
        left: r["bills"]
            .as_array()
            .unwrap()
            .iter()
            .map(|b| b["remainingDueCents"].as_i64().unwrap())
            .collect(),
        owed: r["summary"]["payoffQuoteCents"].as_i64().unwrap(),
    }
}

fn fees() -> Value {
    let arr: Vec<Value> = [1, 2, 3]
        .into_iter()
        .map(|p| json!({"period": p, "feeCents": 2_500, "label": "Fee", "financeCharge": false}))
        .collect();
    json!(arr)
}

#[test]
fn issue_163_paid_twice_in_february_and_one_payment_back_is_not_late() {
    for m in MODELS {
        for on_first in [true, false] {
            let (mut first, mut second) =
                (pay("first", "2026-02-01", BILL), pay("second", "2026-02-03", BILL));
            if on_first {
                first = sent_back(first, "2026-02-10", BILL);
            } else {
                second = sent_back(second, "2026-02-10", BILL);
            }
            let input = build_input(m, "2026-02-25", &[first, second], json!({}));
            let r = look(m, "2026-02-25", &serde_json::to_value(&input.deposits).unwrap().as_array().unwrap().clone(), json!({}));
            assert_eq!(
                (r.past_due, r.days_late, r.left[0], r.left[1]),
                (0, 0, 0, BILL),
                "{m}, on_first={on_first}"
            );
            let cert = certify_servicing_loan(&input).unwrap();
            assert_eq!(cert.status, "CERTIFIED", "{m}, on_first={on_first}: {:?}", cert.invariants);
        }
    }
}

#[test]
fn issue_163_march_paid_on_time_and_second_february_payment_back_is_not_late() {
    let d = [
        pay("first", "2026-02-01", BILL),
        sent_back(pay("second", "2026-02-03", BILL), "2026-03-10", BILL),
        pay("march", "2026-03-01", BILL),
    ];
    for m in MODELS {
        let r = look(m, "2026-03-25", &d, json!({}));
        assert_eq!(
            (r.past_due, r.days_late, &r.left[..3]),
            (0, 0, &[0, 0, BILL][..]),
            "{m}"
        );
        assert_eq!(
            certify_servicing_loan(&build_input(m, "2026-03-25", &d, json!({})))
                .unwrap()
                .status,
            "CERTIFIED",
            "{m}"
        );
    }
}

#[test]
fn issue_163_fifty_dollars_back_from_thousand_leaves_february_paid() {
    let d = [sent_back(pay("p", "2026-02-01", 100_000), "2026-02-05", 5_000)];
    for m in MODELS {
        let r = look(m, "2026-02-20", &d, json!({}));
        assert_eq!(
            (r.past_due, r.days_late, r.left[0], r.left[1]),
            (0, 0, 0, BILL - 6_151),
            "{m}"
        );
    }
}

#[test]
fn issue_163_fee_inside_bill_and_fees_paid_last() {
    let d = [sent_back(pay("p", "2026-01-20", 91_349), "2026-01-25", 40_000)];
    for m in MODELS {
        let r = look(m, "2026-02-20", &d, json!({"perTermFees": fees()}));
        assert_eq!((r.past_due, r.left[0], r.left[1]), (37_500, 37_500, BILL), "{m}");
        assert_eq!(
            certify_servicing_loan(&build_input(m, "2026-02-20", &d, json!({"perTermFees": fees()})))
                .unwrap()
                .status,
            "CERTIFIED",
            "{m}"
        );
    }
    let last_d = [sent_back(pay("p", "2026-01-20", 91_349), "2026-01-25", 500)];
    let last_more = json!({
        "perTermFees": fees(),
        "allocationStrategy": "CUSTOM_ORDER",
        "customWaterfall": ["INTEREST", "PRINCIPAL", "FEES"],
    });
    let r = look(AMORTIZED, "2026-02-20", &last_d, last_more.clone());
    assert_eq!((r.past_due, r.days_late, r.left[0]), (0, 0, 0), "fees paid last");
    assert_eq!(
        certify_servicing_loan(&build_input(AMORTIZED, "2026-02-20", &last_d, last_more))
            .unwrap()
            .status,
        "CERTIFIED"
    );
}

#[test]
fn issue_163_amortized_early_payment_or_extra_principal_back_leaves_payoff_unchanged() {
    let february = pay("february", "2026-02-01", BILL);
    let early = sent_back(pay("early", "2026-02-03", BILL), "2026-02-10", BILL);
    let mut extra_po = sent_back(pay("extra", "2026-02-05", 50_000), "2026-02-10", 50_000);
    extra_po["applyTo"] = json!(["PRINCIPAL"]);
    let extra_ex = sent_back(pay("extra", "2026-02-05", 50_000), "2026-02-10", 50_000);

    for day in ["2026-02-10", "2026-02-25", "2026-03-01"] {
        let base = look(AMORTIZED, day, std::slice::from_ref(&february), json!({})).owed;
        if day == "2026-02-25" {
            assert_eq!(base, 928_520);
        }
        assert_eq!(
            look(AMORTIZED, day, &[february.clone(), early.clone()], json!({})).owed,
            base,
            "early payment {day}"
        );
        assert_eq!(
            look(AMORTIZED, day, &[february.clone(), extra_po.clone()], json!({})).owed,
            base,
            "principal-only {day}"
        );
        assert_eq!(
            look(
                AMORTIZED,
                day,
                &[february.clone(), extra_ex.clone()],
                json!({"convertExcessToPrincipal": true}),
            )
            .owed,
            base,
            "excess-to-principal {day}"
        );
    }
}

#[test]
fn issue_163_extra_principal_back_before_due_bill_keeps_borrower_current() {
    let d = [sent_back(pay("p", "2026-02-01", BILL + 50_000), "2026-02-10", 50_000)];
    for m in MODELS {
        let more = json!({"convertExcessToPrincipal": true});
        let r = look(m, "2026-02-25", &d, more.clone());
        assert_eq!((r.past_due, r.days_late, r.left[0]), (0, 0, 0), "{m}");
        assert_eq!(
            certify_servicing_loan(&build_input(m, "2026-02-25", &d, more))
                .unwrap()
                .status,
            "CERTIFIED",
            "{m}"
        );
    }
}

#[test]
fn issue_163_amortized_three_late_bills_and_thousand_back_matches_kept_money() {
    let d_rf = [sent_back(pay("p", "2026-04-05", 3 * BILL), "2026-04-10", 100_000)];
    let d_kept = [pay("p", "2026-04-05", 3 * BILL - 100_000)];
    let r = look(AMORTIZED, "2026-04-20", &d_rf, json!({}));
    let kept = look(AMORTIZED, "2026-04-20", &d_kept, json!({}));
    assert_eq!(
        (r.owed, r.past_due, &r.left[..4]),
        (865_900, 100_000, &[0, 11_151, BILL, BILL][..])
    );
    assert_eq!((r.owed, r.past_due, r.left), (kept.owed, kept.past_due, kept.left));
    assert_eq!(
        certify_servicing_loan(&build_input(AMORTIZED, "2026-04-20", &d_rf, json!({})))
            .unwrap()
            .status,
        "CERTIFIED"
    );
}

#[test]
fn issue_163_rate_change_absorbed_principal_earns_interest_again_when_refunded() {
    let more = json!({
        "changes": [{"type": "RATE", "id": "r", "effectiveDate": "2026-02-05", "annualRateBps": 1800, "payment": "RECALCULATE"}]
    });
    let february = pay("february", "2026-02-01", BILL);
    let mut extra = sent_back(pay("extra", "2026-02-03", 50_000), "2026-02-10", 50_000);
    extra["applyTo"] = json!(["PRINCIPAL"]);
    for day in ["2026-02-10", "2026-02-25", "2026-03-01"] {
        let without = look(AMORTIZED, day, std::slice::from_ref(&february), more.clone()).owed;
        let with_extra = look(AMORTIZED, day, &[february.clone(), extra.clone()], more.clone()).owed;
        assert_eq!(without - with_extra, 158, "{day}");
        let input = build_input(AMORTIZED, day, &[february.clone(), extra.clone()], more.clone());
        let rep = evaluate_servicing_loan(&input).unwrap();
        assert_eq!(rep.bills.last().unwrap().closing_balance_cents, 0, "{day}");
        let cert = certify_servicing_loan(&input).unwrap();
        assert_eq!(cert.status, "CERTIFIED", "{day}: {:?}", cert.invariants);
    }
    // On 2026-03-15 (unpaid bill #2), Feb saved 158¢ minus 33¢ extra 14-day accrual on the higher
    // b2 opening balance (847_750 vs 842_949) resulting from the smaller recalculated payment.
    let without_mar15 = look(AMORTIZED, "2026-03-15", std::slice::from_ref(&february), more.clone()).owed;
    let with_extra_mar15 = look(AMORTIZED, "2026-03-15", &[february.clone(), extra.clone()], more.clone()).owed;
    assert_eq!(without_mar15 - with_extra_mar15, 125, "2026-03-15");
    let mar15_in = build_input(AMORTIZED, "2026-03-15", &[february.clone(), extra.clone()], more.clone());
    assert_eq!(evaluate_servicing_loan(&mar15_in).unwrap().bills.last().unwrap().closing_balance_cents, 0);
    assert_eq!(certify_servicing_loan(&mar15_in).unwrap().status, "CERTIFIED");
    // Causality: on 2026-02-06 (before the 2026-02-10 refund), the 2026-02-05 RATE RECALCULATE
    // has already adjusted bill #2's payment based on the reduced balance.
    let pre_refund_in = build_input(AMORTIZED, "2026-02-06", &[february.clone(), extra.clone()], more.clone());
    let pre_refund_rep = evaluate_servicing_loan(&pre_refund_in).unwrap();
    let without_pre_rep = evaluate_servicing_loan(&build_input(AMORTIZED, "2026-02-06", std::slice::from_ref(&february), more.clone())).unwrap();
    assert!(
        pre_refund_rep.bills[1].total_due_cents < without_pre_rep.bills[1].total_due_cents,
        "pre-refund recalc should reflect absorbed extra principal"
    );
    assert_eq!(pre_refund_rep.bills.last().unwrap().closing_balance_cents, 0);
}

#[test]
fn issue_163_rate_change_absorbed_principal_refunded_next_month() {
    let more = json!({
        "changes": [{"type": "RATE", "id": "r", "effectiveDate": "2026-02-05", "annualRateBps": 1800, "payment": "RECALCULATE"}]
    });
    let february = pay("february", "2026-02-01", BILL);
    let march = pay("march", "2026-03-01", BILL);
    let mut extra = sent_back(pay("extra", "2026-02-03", 50_000), "2026-03-10", 50_000);
    extra["applyTo"] = json!(["PRINCIPAL"]);
    for day in ["2026-03-25", "2026-04-01"] {
        let input = build_input(AMORTIZED, day, &[february.clone(), extra.clone(), march.clone()], more.clone());
        let rep = evaluate_servicing_loan(&input).unwrap();
        assert_eq!(rep.bills.last().unwrap().closing_balance_cents, 0, "{day}");
        let cert = certify_servicing_loan(&input).unwrap();
        assert_eq!(cert.status, "CERTIFIED", "{day}: {:?}", cert.invariants);
    }
    let wo_apr = look(AMORTIZED, "2026-04-01", &[february.clone(), march.clone()], more.clone()).owed;
    let we_apr = look(AMORTIZED, "2026-04-01", &[february.clone(), extra.clone(), march], more.clone()).owed;
    // Exact 683¢ saved in Feb + 160¢ net saved in Mar before the 2026-03-10 refund.
    assert_eq!(wo_apr - we_apr, 843, "exact Feb 3..Mar 10 savings");

    // Fully paid-ahead b2 (march = 2 * BILL) before the 2026-03-10 refund.
    let march_2x = pay("march", "2026-03-01", 2 * BILL);
    for day in ["2026-03-25", "2026-04-01", "2026-05-01"] {
        let input = build_input(AMORTIZED, day, &[february.clone(), extra.clone(), march_2x.clone()], more.clone());
        let rep = evaluate_servicing_loan(&input).unwrap();
        assert_eq!(rep.bills.last().unwrap().closing_balance_cents, 0, "2x {day}");
        let cert = certify_servicing_loan(&input).unwrap();
        assert_eq!(cert.status, "CERTIFIED", "2x {day}: {:?}", cert.invariants);
    }
}

#[test]
fn issue_163_partial_refund_unreimbursed_by_kept_money_reopens_from_refund_day() {
    let d = [sent_back(pay("p", "2026-02-01", BILL), "2026-02-05", 10_000)];
    for m in MODELS {
        let r = look(m, "2026-02-20", &d, json!({}));
        assert_eq!((r.past_due, r.days_late, r.left[0]), (10_000, 15, 10_000), "{m}");
    }
    // Also verify ALL_DUE_BILLS honors refund reopening & reopen due-date floor.
    let all_due = json!({"waterfallScope": "ALL_DUE_BILLS"});
    let r = look(AMORTIZED, "2026-02-20", &d, all_due.clone());
    assert_eq!((r.past_due, r.days_late), (10_000, 15), "AMORTIZED ALL_DUE_BILLS");
    assert_eq!(
        certify_servicing_loan(&build_input(AMORTIZED, "2026-02-20", &d, all_due))
            .unwrap()
            .status,
        "CERTIFIED"
    );
}

#[test]
fn issue_163_600_loan_duplicate_payment_refund_sweep() {
    let mut seed: u64 = 11;
    let mut next_int = |a: i64, b: i64| -> i64 {
        seed = (seed.wrapping_mul(1_103_515_245).wrapping_add(12_345)) % 2_147_483_648;
        let span = (b - a + 1) as u64;
        a + ((seed % span) as i64)
    };
    let add_days = |iso: &str, n: i64| Ymd::parse(iso).unwrap().add_days(n).to_iso();

    for i in 0..600 {
        let model = MODELS[i % 3];
        let start = format!("2026-{:02}-{:02}", next_int(1, 6), next_int(1, 28));
        let prin = next_int(20, 400) * 10_000;
        let rate_tenths = next_int(50, 240);
        let term = [12, 24, 36, 60][next_int(0, 3) as usize];
        let conv = ["THIRTY_360", "ACTUAL_365"][next_int(0, 1) as usize];

        let plan_in: ServicingLoanInput = serde_json::from_value(json!({
            "id": format!("dup-{i}"),
            "name": "dup",
            "startDate": start,
            "snapshotDate": start,
            "principalCents": prin,
            "annualRateBps": rate_tenths * 10,
            "annualRatePct": (rate_tenths as f64) / 10.0,
            "termMonths": term,
            "billingModel": model,
            "convention": conv,
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "deposits": [],
        }))
        .unwrap();
        let plan_rep = evaluate_servicing_loan(&plan_in).unwrap();
        let bill = plan_rep.bills[0].total_due_cents;
        let paid_n = next_int(1, 4) as usize;
        let mut deps: Vec<Value> = plan_rep.bills[..paid_n]
            .iter()
            .enumerate()
            .map(|(k, b)| pay(&format!("bill {}", k + 1), &b.due_date, bill))
            .collect();
        let twice = add_days(&plan_rep.bills[paid_n - 1].due_date, next_int(1, 9));
        let back = add_days(&twice, next_int(1, 9));
        let snap = add_days(&back, next_int(1, 8));
        let sent = if next_int(0, 1) == 1 { bill } else { (bill + 1) / 2 };
        let on_first = next_int(0, 1) == 1;
        let refund = json!([{"id": "back", "effectiveDate": back, "amountCents": sent}]);
        let mut both = deps.clone();
        if on_first {
            both[paid_n - 1]["refunds"] = refund;
            both.push(pay("again", &twice, bill));
        } else {
            let mut ag = pay("again", &twice, bill);
            ag["refunds"] = refund;
            both.push(ag);
        }
        let mut input_both = plan_in.clone();
        input_both.snapshot_date = snap.clone();
        input_both.deposits = serde_json::from_value(json!(both)).unwrap();
        let rep = evaluate_servicing_loan(&input_both).unwrap();
        assert_eq!(
            (rep.summary.total_past_due_cents, rep.highlights.days_past_due),
            (0, 0),
            "case {i} ({model}) shown late"
        );
        if model == AMORTIZED {
            let mut input_without = plan_in.clone();
            input_without.snapshot_date = snap;
            deps.truncate(paid_n);
            input_without.deposits = serde_json::from_value(json!(deps)).unwrap();
            let rep_w = evaluate_servicing_loan(&input_without).unwrap();
            let kept = bill - sent;
            let off = rep.summary.payoff_quote_cents - (rep_w.summary.payoff_quote_cents - kept);
            assert!(off.abs() <= 1, "case {i} AMORTIZED payoff off by {off}c");
        }
        if i % 6 == 0 {
            let cert = certify_servicing_loan(&input_both).unwrap();
            assert_eq!(cert.status, "CERTIFIED", "case {i}: {:?}", cert.invariants);
        }
    }
}

#[test]
fn issue_163_600_loan_amortized_kept_money_equivalence_sweep() {
    let mut seed: u64 = 5;
    let mut next_int = |a: i64, b: i64| -> i64 {
        seed = (seed.wrapping_mul(1_103_515_245).wrapping_add(12_345)) % 2_147_483_648;
        let span = (b - a + 1) as u64;
        a + ((seed % span) as i64)
    };
    let add_days = |iso: &str, n: i64| Ymd::parse(iso).unwrap().add_days(n).to_iso();

    for i in 0..600 {
        let start = format!("2026-{:02}-{:02}", next_int(1, 6), next_int(1, 28));
        let prin = next_int(20, 400) * 10_000;
        let rate_tenths = next_int(50, 240);
        let term = [12, 24, 36, 60][next_int(0, 3) as usize];
        let conv = ["THIRTY_360", "ACTUAL_365"][next_int(0, 1) as usize];

        let base_in: ServicingLoanInput = serde_json::from_value(json!({
            "id": format!("kept-{i}"),
            "name": "kept",
            "startDate": start,
            "snapshotDate": start,
            "principalCents": prin,
            "annualRateBps": rate_tenths * 10,
            "annualRatePct": (rate_tenths as f64) / 10.0,
            "termMonths": term,
            "billingModel": AMORTIZED,
            "convention": conv,
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "deposits": [],
        }))
        .unwrap();
        let bill = evaluate_servicing_loan(&base_in).unwrap().bills[0].total_due_cents;
        let mults = [0.5_f64, 1.0, 1.0, 1.3, 2.0, 3.0];
        let n_deps = next_int(1, 4) as usize;
        let mut when = start.clone();
        let mut deps: Vec<Value> = Vec::new();
        let mut kept_amts: Vec<i64> = Vec::new();
        for k in 0..n_deps {
            when = add_days(&when, next_int(5, 40));
            let amt = ((bill as f64) * mults[next_int(0, 5) as usize]).round() as i64;
            deps.push(pay(&format!("p{}", k + 1), &when, amt));
            kept_amts.push(amt);
        }
        let mut kept: Vec<Value> = deps.clone();
        let mut back = add_days(&when, next_int(1, 15));
        let n_rfs = next_int(1, 2) as usize;
        let pcts = [0.1_f64, 0.4, 1.0];
        for k in 0..n_rfs {
            let idx = next_int(0, (deps.len() - 1) as i64) as usize;
            let sent = ((kept_amts[idx] as f64) * pcts[next_int(0, 2) as usize]).round() as i64;
            if sent < 100 {
                continue;
            }
            let arr = deps[idx]
                .as_object_mut()
                .unwrap()
                .entry("refunds")
                .or_insert_with(|| json!([]));
            arr.as_array_mut().unwrap().push(json!({
                "id": format!("back {}", k + 1),
                "effectiveDate": back,
                "amountCents": sent,
            }));
            kept_amts[idx] -= sent;
            kept[idx]["amountCents"] = json!(kept_amts[idx]);
            back = add_days(&back, next_int(0, 10));
        }
        let snap = add_days(&back, next_int(1, 30));
        let kept_filtered: Vec<Value> = kept
            .into_iter()
            .enumerate()
            .filter(|(idx, _)| kept_amts[*idx] > 0)
            .map(|(_, v)| v)
            .collect();
        let mut in_a = base_in.clone();
        in_a.snapshot_date = snap.clone();
        in_a.deposits = serde_json::from_value(json!(deps)).unwrap();
        let mut in_b = base_in;
        in_b.snapshot_date = snap;
        in_b.deposits = serde_json::from_value(json!(kept_filtered)).unwrap();
        let a = evaluate_servicing_loan(&in_a).unwrap();
        let b = evaluate_servicing_loan(&in_b).unwrap();
        assert!(
            (a.summary.payoff_quote_cents - b.summary.payoff_quote_cents).abs() <= 1,
            "case {i}: payoff {} != {}",
            a.summary.payoff_quote_cents,
            b.summary.payoff_quote_cents
        );
        assert_eq!(
            a.summary.total_past_due_cents, b.summary.total_past_due_cents,
            "case {i}: past due mismatch"
        );
    }
}

#[test]
fn issue_163_tamper_killers_catch_false_past_due_and_phantom_refund_interest() {
    // 1. False past due on duplicate-payment refund must fail INV_BILL_CONSERVATION.
    let d_dup = [
        sent_back(pay("first", "2026-02-01", BILL), "2026-02-10", BILL),
        pay("second", "2026-02-03", BILL),
    ];
    let input_dup = build_input(AMORTIZED, "2026-02-25", &d_dup, json!({}));
    let mut rep_dup = evaluate_servicing_loan(&input_dup).unwrap();
    assert_eq!(
        verify_servicing_report_invariants(&input_dup, &rep_dup)
            .unwrap()
            .status,
        "CERTIFIED"
    );
    rep_dup.summary.total_past_due_cents = BILL;
    rep_dup.highlights.days_past_due = 15;
    rep_dup.highlights.is_past_due = true;
    rep_dup.bills[0].paid_interest_cents = 0;
    rep_dup.bills[0].paid_principal_cents = 0;
    rep_dup.bills[0].total_paid_cents = 0;
    rep_dup.bills[0].remaining_due_cents = BILL;
    rep_dup.bills[0].payments.clear();
    rep_dup.bills[0].days_past_due = 15;
    rep_dup.bills[0].status = "PAST_DUE".into();
    let b1_int = rep_dup.bills[1].scheduled_interest_cents;
    let b1_prin = rep_dup.bills[1].scheduled_principal_cents;
    rep_dup.bills[1].paid_interest_cents = b1_int;
    rep_dup.bills[1].paid_principal_cents = b1_prin;
    rep_dup.bills[1].total_paid_cents = BILL;
    rep_dup.bills[1].remaining_due_cents = 0;
    rep_dup.bills[1].days_past_due = 0;
    rep_dup.bills[1].status = "PAID".into();
    rep_dup.bills[1].payments = vec![BillPaymentSlice {
        deposit_id: "second".into(),
        effective_date: "2026-02-03".into(),
        allocated_fees_cents: 0,
        allocated_interest_cents: b1_int,
        allocated_principal_cents: b1_prin,
        total_cents: BILL,
    }];
    let cert_dup = verify_servicing_report_invariants(&input_dup, &rep_dup).unwrap();
    assert_eq!(cert_dup.status, "INVARIANT_FAILED", "verifier must reject false past-due after refund");
    assert!(
        cert_dup.invariants[0].detail.contains("Past due"),
        "expected Check 1a FIFO bound failure, got: {}",
        cert_dup.invariants[0].detail
    );

    // 2. Phantom AMORTIZED refund interest (+398c on Example 4) must fail INV_PAYOFF_IDENTITY.
    let d_ex4 = [
        pay("first", "2026-02-01", BILL),
        sent_back(pay("second", "2026-02-03", BILL), "2026-02-10", BILL),
    ];
    let input_ex4 = build_input(AMORTIZED, "2026-02-25", &d_ex4, json!({}));
    let mut rep_ex4 = evaluate_servicing_loan(&input_ex4).unwrap();
    assert_eq!(
        verify_servicing_report_invariants(&input_ex4, &rep_ex4)
            .unwrap()
            .status,
        "CERTIFIED"
    );
    rep_ex4.summary.accrued_interest_to_snapshot_cents += 398;
    rep_ex4.summary.payoff_quote_cents += 398;
    let cert_ex4 = verify_servicing_report_invariants(&input_ex4, &rep_ex4).unwrap();
    assert_eq!(cert_ex4.status, "INVARIANT_FAILED", "verifier must reject phantom AMORTIZED refund interest");
}
