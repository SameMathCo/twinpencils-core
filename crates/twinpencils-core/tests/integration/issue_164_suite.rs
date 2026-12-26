//! Regression & invariant suite for Issue #164:
//! 1. AMORTIZED: refreshing interest-only bills after a refund raises future IO bills to match
//!    the restored principal balance, pulling cash back from later bills if needed.
//! 2. DSI & MOB: shrinking an IO bill moves excess cash (including principal slices) forward
//!    onto subsequent bills so no bill ever shows `totalPaidCents > totalDueCents`.
//! 3. Both forward and backward payment-slice sync keep `bills[].payments` and
//!    `depositTraces[].billAllocations` strictly reconciled and CERTIFIED.
//! 4. Tamper killer proves `certify_servicing_loan` rejects stale post-refund AMORTIZED IO bills.

use serde_json::{json, Value};
use twinpencils_core::date::Ymd;
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::servicing::{evaluate_servicing_loan, ServicingLoanInput};

const DAILY: &str = "DAILY_SIMPLE_INTEREST";
const MONTHLY: &str = "MONTHLY_ON_BALANCE";
const AMORTIZED: &str = "AMORTIZED";

fn pay(id: &str, day: &str, cents: i64, sent_back: Option<(&str, i64)>, more: Value) -> Value {
    let mut v = json!({"id": id, "effectiveDate": day, "amountCents": cents});
    if let Some((rd, rc)) = sent_back {
        v["refunds"] = json!([{"id": format!("{id} back"), "effectiveDate": rd, "amountCents": rc}]);
    }
    if let Some(obj) = more.as_object() {
        for (k, val) in obj {
            v[k] = val.clone();
        }
    }
    v
}

fn loan(model: &str, snapshot: &str, deposits: &[Value], more: Value) -> ServicingLoanInput {
    let mut v = json!({
        "id": "io",
        "name": "io",
        "startDate": "2026-01-01",
        "snapshotDate": snapshot,
        "principalCents": 1_000_000,
        "annualRateBps": 1200,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "interestOnlyPeriods": 3,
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

#[test]
fn issue_164_io_bills_rise_again_after_principal_refund() {
    let principal = [
        pay("feb", "2026-02-01", 10_000, None, json!({})),
        pay(
            "extra",
            "2026-02-10",
            200_000,
            Some(("2026-02-20", 100_000)),
            json!({"applyTo": ["PRINCIPAL"]}),
        ),
    ];
    for model in [DAILY, AMORTIZED] {
        let input = loan(model, "2026-02-25", &principal, json!({}));
        let rep = evaluate_servicing_loan(&input).unwrap();
        assert_eq!(
            (rep.bills[1].total_due_cents, rep.bills[2].total_due_cents),
            (8_967, 9_000),
            "{model}"
        );
        let cert = certify_servicing_loan(&input).unwrap();
        assert_eq!(cert.status, "CERTIFIED", "{model}: {:?}", cert.invariants);
    }
}

#[test]
fn issue_164_amortized_io_bills_rise_after_money_paid_ahead_refund() {
    let ahead = [pay("p", "2026-02-01", 50_000, Some(("2026-02-05", 10_000)), json!({}))];
    let input = loan(AMORTIZED, "2026-02-20", &ahead, json!({}));
    let rep = evaluate_servicing_loan(&input).unwrap();
    assert_eq!(
        (rep.bills[1].total_due_cents, rep.bills[2].total_due_cents),
        (9_987, 10_000)
    );
    for b in &rep.bills {
        assert!(b.total_paid_cents <= b.total_due_cents, "bill #{} overpaid", b.bill_no);
    }
    let cert = certify_servicing_loan(&input).unwrap();
    assert_eq!(cert.status, "CERTIFIED", "{:?}", cert.invariants);
}

#[test]
fn issue_164_money_above_smaller_io_bill_moves_forward_with_cert() {
    let ahead = [pay("p", "2026-02-01", 50_000, Some(("2026-02-05", 10_000)), json!({}))];
    for model in [DAILY, MONTHLY] {
        let input = loan(model, "2026-02-20", &ahead, json!({}));
        let rep = evaluate_servicing_loan(&input).unwrap();
        let got: Vec<(i64, i64)> = rep.bills[..3]
            .iter()
            .map(|b| (b.total_due_cents, b.total_paid_cents))
            .collect();
        assert_eq!(got, vec![(10_000, 10_000), (9_687, 9_687), (9_700, 9_700)], "{model}");
        assert_eq!(rep.bills[3].remaining_due_cents, 116_740 - 10_613, "{model}");
        let cert = certify_servicing_loan(&input).unwrap();
        assert_eq!(cert.status, "CERTIFIED", "{model}: {:?}", cert.invariants);
    }
}

#[test]
fn issue_164_first_io_bill_shrink_moves_excess_to_second_bill() {
    let deps = [pay("p", "2026-01-20", 210_000, Some(("2026-01-25", 200_000)), json!({}))];
    let input = loan(DAILY, "2026-02-15", &deps, json!({}));
    let rep = evaluate_servicing_loan(&input).unwrap();
    assert_eq!(
        (
            rep.bills[0].total_due_cents,
            rep.bills[0].total_paid_cents,
            rep.bills[1].total_paid_cents
        ),
        (9_653, 9_653, 347)
    );
    let cert = certify_servicing_loan(&input).unwrap();
    assert_eq!(cert.status, "CERTIFIED", "{:?}", cert.invariants);
}

#[test]
fn issue_164_keep_without_refund_io_bills_unchanged() {
    let deps = [
        pay("feb", "2026-02-01", 10_000, None, json!({})),
        pay("extra", "2026-02-10", 200_000, None, json!({"applyTo": ["PRINCIPAL"]})),
    ];
    for model in [DAILY, AMORTIZED] {
        let rep = evaluate_servicing_loan(&loan(model, "2026-02-25", &deps, json!({}))).unwrap();
        assert_eq!(
            (rep.bills[1].total_due_cents, rep.bills[2].total_due_cents),
            (8_600, 8_000),
            "{model}"
        );
    }
}

#[test]
fn issue_164_400_loan_io_refund_sweep_all_models() {
    let mut seed: u64 = 3;
    let mut next_int = |a: i64, b: i64| -> i64 {
        seed = (seed.wrapping_mul(1_103_515_245).wrapping_add(12_345)) % 2_147_483_648;
        let span = (b - a + 1) as u64;
        a + ((seed % span) as i64)
    };
    let add_days = |iso: &str, n: i64| Ymd::parse(iso).unwrap().add_days(n).to_iso();

    let models = [DAILY, MONTHLY, AMORTIZED];
    let mults = [1.0_f64, 1.5, 3.0, 8.0];
    let pcts = [0.1_f64, 0.4, 0.8];
    for i in 0..400 {
        let model = models[i % 3];
        let principal = next_int(20, 400) * 10_000;
        let rate_tenths = next_int(50, 240);
        let start = format!("2026-{:02}-{:02}", next_int(1, 6), next_int(1, 28));
        let month = (principal as f64) * ((rate_tenths as f64) / 10.0) / 1_200.0;
        let paid = add_days(&start, next_int(5, 45));
        let back = add_days(&paid, next_int(1, 20));
        let amt = (month * mults[next_int(0, 3) as usize]).round() as i64;
        let sent = ((amt as f64) * pcts[next_int(0, 2) as usize]).round() as i64;
        let snap = add_days(&back, next_int(0, 30));
        let deps = [pay("p", &paid, amt, Some((&back, sent)), json!({}))];
        let term = [12, 24, 36][next_int(0, 2) as usize];
        let io_periods = next_int(1, 4);
        let conv = ["THIRTY_360", "ACTUAL_365"][next_int(0, 1) as usize];
        let input = loan(
            model,
            &snap,
            &deps,
            json!({
                "principalCents": principal,
                "annualRateBps": rate_tenths * 10,
                "annualRatePct": (rate_tenths as f64) / 10.0,
                "startDate": start,
                "termMonths": term,
                "interestOnlyPeriods": io_periods,
                "convention": conv,
            }),
        );
        let rep = evaluate_servicing_loan(&input).unwrap();
        for b in &rep.bills {
            assert!(
                b.total_paid_cents <= b.total_due_cents,
                "case {i} ({model}) bill #{} has {} > {}",
                b.bill_no,
                b.total_paid_cents,
                b.total_due_cents
            );
        }
        let cert = certify_servicing_loan(&input).unwrap();
        assert_eq!(cert.status, "CERTIFIED", "case {i} ({model}): {:?}", cert.invariants);
    }
}

#[test]
fn issue_164_tamper_killer_catches_stale_amortized_io_bill_after_refund() {
    let principal = [
        pay("feb", "2026-02-01", 10_000, None, json!({})),
        pay(
            "extra",
            "2026-02-10",
            200_000,
            Some(("2026-02-20", 100_000)),
            json!({"applyTo": ["PRINCIPAL"]}),
        ),
    ];
    let input = loan(AMORTIZED, "2026-02-25", &principal, json!({}));
    let mut rep = evaluate_servicing_loan(&input).unwrap();
    assert_eq!(
        verify_servicing_report_invariants(&input, &rep)
            .unwrap()
            .status,
        "CERTIFIED"
    );
    // Simulate stale April IO bill left at $8,000 balance ($80.00) after $1,000 refund raised balance to $9,000.
    rep.bills[2].closing_balance_cents = 800_000;
    rep.bills[2].scheduled_interest_cents = 8_000;
    rep.bills[2].total_due_cents = 8_000;
    rep.bills[2].remaining_due_cents = 8_000;
    let cert = verify_servicing_report_invariants(&input, &rep).unwrap();
    assert_eq!(cert.status, "INVARIANT_FAILED", "verifier must reject stale AMORTIZED IO bill after refund");
}
