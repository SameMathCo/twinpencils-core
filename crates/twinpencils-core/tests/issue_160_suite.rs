//! Regression, randomized sweep, and tamper-killer suite for Issue #160:
//! Multiple refunds on the same day after a payoff must never drop or create cash,
//! and `INV_CASH_CONSERVATION` must enforce input-vs-totals penny conservation.

use serde_json::{json, Value};
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::servicing::{evaluate_servicing_loan, ServicingLoanInput};

const MODELS: [&str; 3] = ["DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE", "AMORTIZED"];

fn pay(id: &str, day: &str, cents: i64) -> Value {
    json!({"id": id, "effectiveDate": day, "amountCents": cents})
}

fn sent_back(mut deposit: Value, id: &str, day: &str, cents: i64) -> Value {
    if cents > 0 {
        deposit["refunds"] = json!([{"id": id, "effectiveDate": day, "amountCents": cents}]);
    }
    deposit
}

fn input_val(model: &str, snapshot: &str, deposits: &[Value]) -> ServicingLoanInput {
    serde_json::from_value(json!({
        "id": "refunds-160",
        "name": "refunds-160",
        "startDate": "2026-01-01",
        "snapshotDate": snapshot,
        "principalCents": 1_000_000,
        "annualRateBps": 1200,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": model,
        "allocationStrategy": "FIFO",
        "convention": "ACTUAL_365",
        "roundingMode": "ROUND_HALF_UP",
        "deposits": deposits,
    }))
    .unwrap()
}

fn report(model: &str, snapshot: &str, deposits: &[Value]) -> Value {
    serde_json::to_value(evaluate_servicing_loan(&input_val(model, snapshot, deposits)).unwrap()).unwrap()
}

fn state(model: &str, snapshot: &str, deposits: &[Value]) -> (i64, i64, bool) {
    let r = report(model, snapshot, deposits);
    (
        r["summary"]["payoffQuoteCents"].as_i64().unwrap(),
        r["summary"]["unallocatedOverpaymentCents"].as_i64().unwrap_or(0),
        r["highlights"]["isPaidInFull"].as_bool().unwrap(),
    )
}

fn bill(model: &str) -> i64 {
    report(model, "2026-01-01", &[])["bills"][0]["totalDueCents"]
        .as_i64()
        .unwrap()
}

fn on_time(model: &str) -> Vec<Value> {
    ["2026-02-01", "2026-03-01"]
        .iter()
        .map(|d| pay(d, d, bill(model)))
        .collect()
}

fn too_much(model: &str, part: i64) -> Vec<Value> {
    let mut d = on_time(model);
    let quote = state(model, "2026-03-10", &d).0;
    d.push(sent_back(pay("payoff", "2026-03-10", quote), "part of the payoff", "2026-03-20", part));
    d.push(sent_back(pay("autopay", "2026-03-12", bill(model)), "autopay", "2026-03-20", bill(model)));
    d
}

#[test]
fn issue_160_fifty_dollars_too_much_goes_back_and_is_owed_again() {
    for m in MODELS {
        let deps = too_much(m, 5_000);
        assert_eq!(state(m, "2026-03-20", &deps), (5_000, 0, false), "{m}");
        let c = certify_servicing_loan(&input_val(m, "2026-03-20", &deps)).unwrap();
        assert_eq!(c.status, "CERTIFIED", "{m}: {:?}", c.invariants);
    }
}

#[test]
fn issue_160_thirty_days_later_earns_49_cents() {
    let m = "DAILY_SIMPLE_INTEREST";
    assert_eq!(state(m, "2026-04-19", &too_much(m, 5_000)).0, 5_049);
}

#[test]
fn issue_160_one_refund_equals_two_refunds_on_same_day() {
    for m in MODELS {
        let two = too_much(m, 5_000);
        let mut one: Vec<Value> = two.clone();
        for d in &mut one {
            d.as_object_mut().unwrap().remove("refunds");
        }
        let mut all = pay("all in one", "2026-03-20", bill(m) + 5_000);
        all["isAdhocRefund"] = json!(true);
        one.push(all);
        assert_eq!(state(m, "2026-03-20", &two), state(m, "2026-03-20", &one), "{m}");
        assert_eq!(certify_servicing_loan(&input_val(m, "2026-03-20", &one)).unwrap().status, "CERTIFIED", "{m}");
    }
}

#[test]
fn issue_160_extra_on_one_payment_and_payoff_on_another_repaid_same_day() {
    for m in MODELS {
        let mut d = on_time(m);
        d.push(pay("extra", "2026-03-05", 300_000));
        let payoff = state(m, "2026-03-10", &d).0 + 10_000;
        d[2] = sent_back(d[2].clone(), "too much", "2026-03-20", 10_000);
        d.push(sent_back(pay("payoff", "2026-03-10", payoff), "wrong account", "2026-03-20", payoff));
        d.push(pay("payoff again", "2026-03-20", payoff));
        assert_eq!(state(m, "2026-03-20", &d), (0, 0, true), "{m}");
        let c = certify_servicing_loan(&input_val(m, "2026-03-20", &d)).unwrap();
        assert_eq!(c.status, "CERTIFIED", "{m}: {:?}", c.invariants);
    }
}

#[test]
fn issue_160_only_extra_refunded_stays_paid_off() {
    for m in MODELS {
        assert_eq!(state(m, "2026-04-19", &too_much(m, 0)), (0, 0, true), "{m}");
    }
}

#[test]
fn issue_160_randomized_post_payoff_multi_refund_sweep_300_loans() {
    let mut seed = 160_2026u64;
    let mut next = |lo: u64, hi: u64| -> u64 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        lo + ((seed >> 33) % (hi - lo + 1))
    };
    let mut checked = 0usize;
    for i in 0..100usize {
        let prin = (next(20, 300) * 10_000) as i64;
        let rate_bps = next(600, 2400) as i64;
        let term = [6u32, 12, 24][next(0, 2) as usize];
        let paid_bills = next(1, (term - 1) as u64) as usize;
        let po_off = next(3, 25) as i64;
        let over = (next(0, 1) * next(1, 200) * 100) as i64;
        let part_extra = (next(1, 50) * 100) as i64;
        let extra_cnt = next(1, 2) as usize;
        let extra_amts: Vec<i64> = (0..extra_cnt).map(|_| (next(10, 300) * 100) as i64).collect();
        let snap_off = next(0, 60) as i64;

        for m in MODELS {
            let base: ServicingLoanInput = serde_json::from_value(json!({
                "id": format!("R160-{m}-{i}"),
                "name": format!("R160-{m}-{i}"),
                "startDate": "2025-01-01",
                "snapshotDate": "2025-01-01",
                "principalCents": prin,
                "annualRateBps": rate_bps,
                "termMonths": term,
                "billingModel": m,
                "allocationStrategy": "FIFO",
                "convention": "ACTUAL_365",
                "roundingMode": "ROUND_HALF_UP",
            }))
            .unwrap();
            let sched = evaluate_servicing_loan(&base).unwrap();
            let b0 = sched.bills[0].total_due_cents;
            let mut deps: Vec<Value> = sched.bills[..paid_bills]
                .iter()
                .enumerate()
                .map(|(k, b)| pay(&format!("B{}", k + 1), &b.due_date, b0))
                .collect();
            let last_due = twinpencils_core::date::Ymd::parse(&sched.bills[paid_bills - 1].due_date).unwrap();
            let po_day = last_due.add_days(po_off);
            let send_day = po_day.add_days(40);
            let snap_day = send_day.add_days(snap_off);

            let mut q_v = serde_json::to_value(&base).unwrap();
            q_v["snapshotDate"] = json!(po_day.to_iso());
            q_v["deposits"] = json!(deps);
            let owed = evaluate_servicing_loan(&serde_json::from_value(q_v).unwrap())
                .unwrap()
                .summary
                .payoff_quote_cents;
            deps.push(sent_back(
                pay("payoff", &po_day.to_iso(), owed + over),
                "part",
                &send_day.to_iso(),
                over + part_extra,
            ));
            for (k, c) in extra_amts.iter().enumerate() {
                let d = po_day.add_days(10 * (k as i64 + 1));
                deps.push(sent_back(
                    pay(&format!("later{}", k + 1), &d.to_iso(), *c),
                    &format!("all{}", k + 1),
                    &send_day.to_iso(),
                    *c,
                ));
            }
            let mut final_v = serde_json::to_value(&base).unwrap();
            final_v["snapshotDate"] = json!(snap_day.to_iso());
            final_v["deposits"] = json!(deps);
            let l: ServicingLoanInput = serde_json::from_value(final_v).unwrap();
            let r = evaluate_servicing_loan(&l).unwrap();
            let rec: i64 = l.deposits.iter().map(|d| d.amount_cents).sum();
            let refd: i64 = l.deposits.iter().flat_map(|d| &d.refunds).map(|rf| rf.amount_cents).sum();
            assert_eq!(
                rec - refd,
                r.summary.total_paid_cents + r.summary.unallocated_overpayment_cents,
                "{m} loan {i} cash conservation failed"
            );
            assert_eq!(r.summary.total_refunded_cents, refd, "{m} loan {i} totalRefunded mismatch");
            let c = certify_servicing_loan(&l).unwrap();
            assert_eq!(
                c.status, "CERTIFIED",
                "{m} loan {i} cert failed: {:?}",
                c.invariants.iter().filter(|inv| !inv.passed).collect::<Vec<_>>()
            );
            checked += 1;
        }
    }
    assert_eq!(checked, 300);
}

#[test]
fn issue_160_tamper_killers_reject_vanished_and_created_cash() {
    // 1. Simulated v0.12.0 vanished $50 refund (total_paid stays $50 too high, payoff=$0)
    let l1 = input_val("DAILY_SIMPLE_INTEREST", "2026-03-20", &too_much("DAILY_SIMPLE_INTEREST", 5_000));
    let mut t1 = evaluate_servicing_loan(&l1).unwrap();
    t1.summary.total_paid_principal_cents += 5_000;
    t1.summary.total_paid_cents += 5_000;
    t1.summary.payoff_quote_cents = 0;
    t1.summary.remaining_principal_cents = 0;
    t1.deposit_traces[2].allocated_principal_cents += 5_000;
    t1.deposit_traces[2].net_applied_cents += 5_000;
    t1.deposit_traces[2].refunded_cents = 0;
    assert_eq!(verify_servicing_report_invariants(&l1, &t1).unwrap().status, "INVARIANT_FAILED");

    // 2. Simulated v0.12.0 created $100 overpayment (overpayment=$100 when net cash == exact paid)
    let l2 = input_val("DAILY_SIMPLE_INTEREST", "2026-03-20", &too_much("DAILY_SIMPLE_INTEREST", 0));
    let mut t2 = evaluate_servicing_loan(&l2).unwrap();
    t2.summary.unallocated_overpayment_cents += 10_000;
    t2.highlights.overpayment_cents += 10_000;
    assert_eq!(verify_servicing_report_invariants(&l2, &t2).unwrap().status, "INVARIANT_FAILED");
}
