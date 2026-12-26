//! Regression, randomized sweep, and tamper-killer suite for Issue #156:
//! `AMORTIZED` loans with `interestAdjustmentCreditToPrincipal: true` must apply
//! interest credits to open interest first and spill any excess onto principal
//! (never dropping the credit), and `ProofCertificateV1` must catch dropped credits.

use serde_json::{json, Value};
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::servicing::{evaluate_servicing_loan, ServicingLoanInput};

const MODELS: [&str; 3] = ["DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE", "AMORTIZED"];

fn first(i: usize) -> String {
    format!("{}-{:02}-01", 2026 + (i + 1) / 12, (i + 1) % 12 + 1)
}

fn loan(model: &str, snapshot: &str, paid: usize, more: Value) -> ServicingLoanInput {
    let mut x = json!({
        "id": "credit-156",
        "name": "credit-156",
        "startDate": "2026-01-01",
        "snapshotDate": snapshot,
        "principalCents": 1_000_000,
        "annualRateBps": 1200,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": model,
        "convention": "THIRTY_360",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "deposits": (0..paid).map(|i| json!({
            "id": format!("P{}", i + 1),
            "effectiveDate": first(i),
            "amountCents": 88_849
        })).collect::<Vec<_>>(),
        "interestAdjustmentCreditToPrincipal": true,
        "interestAdjustments": [{
            "id": "goodwill",
            "effectiveDate": "2026-02-01",
            "amountCents": -50_000
        }],
    });
    x.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    serde_json::from_value(x).unwrap_or_else(|e| panic!("{model}: {e}"))
}

fn summary(model: &str, snapshot: &str, paid: usize, more: Value) -> Value {
    serde_json::to_value(evaluate_servicing_loan(&loan(model, snapshot, paid, more)).unwrap())
        .unwrap()["summary"]
        .clone()
}

#[test]
fn issue_156_500_credit_reduces_payoff_on_same_day() {
    for m in MODELS {
        assert_eq!(summary(m, "2026-02-01", 0, json!({}))["payoffQuoteCents"], 960_000, "{m}");
        assert_eq!(
            summary(m, "2026-02-01", 1, json!({}))["payoffQuoteCents"],
            871_151,
            "{m} with payment"
        );
        let c0 = certify_servicing_loan(&loan(m, "2026-02-01", 0, json!({}))).unwrap();
        let c1 = certify_servicing_loan(&loan(m, "2026-02-01", 1, json!({}))).unwrap();
        assert_eq!(c0.status, "CERTIFIED", "{m} 0 paid: {:?}", c0.invariants);
        assert_eq!(c1.status, "CERTIFIED", "{m} 1 paid: {:?}", c1.invariants);
    }
}

#[test]
fn issue_156_mid_period_credit_counts_and_certifies() {
    let more = json!({
        "interestAdjustments": [{
            "id": "goodwill",
            "effectiveDate": "2026-01-20",
            "amountCents": -50_000
        }]
    });
    for (m, expected) in [
        ("DAILY_SIMPLE_INTEREST", 959_840),
        ("MONTHLY_ON_BALANCE", 959_500),
        ("AMORTIZED", 959_840),
    ] {
        assert_eq!(summary(m, "2026-02-01", 0, more.clone())["payoffQuoteCents"], expected, "{m}");
        let c = certify_servicing_loan(&loan(m, "2026-02-01", 0, more.clone())).unwrap();
        assert_eq!(c.status, "CERTIFIED", "{m}: {:?}", c.invariants);
    }
    let mob_by_days = json!({
        "partialMonths": { "periodLength": "WHOLE", "extraPrincipal": "BY_DAYS" },
        "interestAdjustments": [{
            "id": "goodwill",
            "effectiveDate": "2026-01-20",
            "amountCents": -50_000
        }]
    });
    assert_eq!(
        summary("MONTHLY_ON_BALANCE", "2026-02-01", 0, mob_by_days.clone())["payoffQuoteCents"],
        959_816
    );
    let c_bd = certify_servicing_loan(&loan("MONTHLY_ON_BALANCE", "2026-02-01", 0, mob_by_days)).unwrap();
    assert_eq!(c_bd.status, "CERTIFIED", "MOB BY_DAYS: {:?}", c_bd.invariants);
}

#[test]
fn issue_156_over_whole_loan_borrower_gets_at_least_500() {
    for m in MODELS {
        let l = loan(m, &first(11), 12, json!({}));
        let left = serde_json::to_value(evaluate_servicing_loan(&l).unwrap()).unwrap()["summary"]
            ["unallocatedOverpaymentCents"]
            .as_i64()
            .unwrap();
        assert!(left >= 50_000, "{m}: {left} left over");
        let c = certify_servicing_loan(&l).unwrap();
        assert_eq!(c.status, "CERTIFIED", "{m}: {:?}", c.invariants);
    }
}

#[test]
fn issue_156_credit_pays_open_interest_before_principal() {
    for m in MODELS {
        let without = summary(m, "2026-02-10", 0, json!({"interestAdjustments": []}))["payoffQuoteCents"]
            .as_i64()
            .unwrap();
        let more = json!({
            "interestAdjustments": [{
                "id": "goodwill",
                "effectiveDate": "2026-02-10",
                "amountCents": -8_000
            }]
        });
        let s = summary(m, "2026-02-10", 0, more.clone());
        assert_eq!(s["payoffQuoteCents"], without - 8_000, "{m}");
        assert_eq!(s["remainingPrincipalCents"], 1_000_000, "{m}");
        let c = certify_servicing_loan(&loan(m, "2026-02-10", 0, more)).unwrap();
        assert_eq!(c.status, "CERTIFIED", "{m}: {:?}", c.invariants);
    }
}

#[test]
fn issue_156_without_switch_credit_still_worth_500() {
    for m in MODELS {
        let more = json!({"interestAdjustmentCreditToPrincipal": false});
        assert_eq!(summary(m, "2026-02-01", 1, more.clone())["payoffQuoteCents"], 871_151, "{m}");
        let c = certify_servicing_loan(&loan(m, "2026-02-01", 1, more)).unwrap();
        assert_eq!(c.status, "CERTIFIED", "{m}: {:?}", c.invariants);
    }
}

#[test]
fn issue_156_randomized_amortized_credit_sweep_500_loans() {
    let mut seed = 156_2026u64;
    let mut next = |lo: u64, hi: u64| -> u64 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        lo + ((seed >> 33) % (hi - lo + 1))
    };
    let mut certified = 0usize;
    for i in 0..500usize {
        let prin = (next(20, 250) * 10_000) as i64;
        let rate_bps = next(400, 2400) as i64;
        let term = [6u32, 12, 24][next(0, 2) as usize];
        let paid = next(0, term as u64) as usize;
        let adj_month = next(1, term as u64) as usize;
        let adj_day = next(1, 28);
        let adj_date = format!("{}-{:02}-{:02}", 2026 + (adj_month - 1) / 12, ((adj_month - 1) % 12) + 1, adj_day);
        let credit_cents = (next(25, 1000) * 100) as i64;
        let snap_month = (adj_month + next(0, 2) as usize).min(term as usize);
        let snap_date = format!("{}-{:02}-28", 2026 + (snap_month - 1) / 12, ((snap_month - 1) % 12) + 1);

        let base_in: ServicingLoanInput = serde_json::from_value(json!({
            "id": format!("R156-{i}"),
            "name": format!("R156-{i}"),
            "startDate": "2026-01-01",
            "snapshotDate": snap_date,
            "principalCents": prin,
            "annualRateBps": rate_bps,
            "termMonths": term,
            "billingModel": "AMORTIZED",
            "convention": "THIRTY_360",
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "interestAdjustmentCreditToPrincipal": true,
        }))
        .unwrap();
        let sched = evaluate_servicing_loan(&base_in).unwrap();
        let deposits: Vec<Value> = sched.bills[..paid]
            .iter()
            .enumerate()
            .map(|(k, b)| json!({ "id": format!("P{}", k + 1), "effectiveDate": b.due_date, "amountCents": b.total_due_cents }))
            .collect();
        let mut with_credit_v = serde_json::to_value(&base_in).unwrap();
        with_credit_v["deposits"] = json!(deposits);
        with_credit_v["interestAdjustments"] = json!([{
            "id": "C1",
            "effectiveDate": adj_date,
            "amountCents": -credit_cents
        }]);
        let mut no_credit_v = with_credit_v.clone();
        no_credit_v["interestAdjustments"] = json!([]);
        let with_credit: ServicingLoanInput = serde_json::from_value(with_credit_v).unwrap();
        let no_credit: ServicingLoanInput = serde_json::from_value(no_credit_v).unwrap();

        let r_with = evaluate_servicing_loan(&with_credit).unwrap();
        let r_no = evaluate_servicing_loan(&no_credit).unwrap();
        let net_with = r_with.summary.payoff_quote_cents - r_with.summary.unallocated_overpayment_cents;
        let net_no = r_no.summary.payoff_quote_cents - r_no.summary.unallocated_overpayment_cents;
        assert!(
            net_with <= net_no - credit_cents || r_with.summary.payoff_quote_cents == 0,
            "loan {i} dropped credit: net_with={net_with}, net_no={net_no}, credit={credit_cents}, adj={adj_date}, snap={snap_date}, paid={paid}/{term}"
        );
        let cert = certify_servicing_loan(&with_credit).unwrap();
        assert_eq!(
            cert.status, "CERTIFIED",
            "loan {i} failed cert: {:?}",
            cert.invariants.iter().filter(|inv| !inv.passed).collect::<Vec<_>>()
        );
        certified += 1;
    }
    assert_eq!(certified, 500);
}

#[test]
fn issue_156_tamper_killers_reject_dropped_credit_open_and_paid_off() {
    // 1. Open AMORTIZED (0 paid): simulate v0.11.1 dropping the $400 principal spill
    let l0 = loan("AMORTIZED", "2026-02-01", 0, json!({}));
    let mut t0 = evaluate_servicing_loan(&l0).unwrap();
    t0.summary.remaining_principal_cents = 1_000_000;
    t0.summary.accrued_interest_to_snapshot_cents = 10_000;
    t0.summary.payoff_quote_cents = 1_010_000;
    t0.summary.unused_interest_credit_cents = 0;
    let c0 = verify_servicing_report_invariants(&l0, &t0).unwrap();
    assert_eq!(c0.status, "INVARIANT_FAILED", "open 0-paid dropped credit must fail");

    // 2. Open AMORTIZED (1 paid): simulate v0.11.1 dropping the $500 credit
    let l1 = loan("AMORTIZED", "2026-02-01", 1, json!({}));
    let mut t1 = evaluate_servicing_loan(&l1).unwrap();
    t1.summary.remaining_principal_cents += 40_000;
    t1.summary.payoff_quote_cents += 50_000;
    t1.summary.unused_interest_credit_cents = 0;
    let c1 = verify_servicing_report_invariants(&l1, &t1).unwrap();
    assert_eq!(c1.status, "INVARIANT_FAILED", "open 1-paid dropped credit must fail");

    // 3. Paid-off AMORTIZED (12 paid): simulate v0.11.1 collecting full P+I and leaving only $0.02 overpaid
    let l12 = loan("AMORTIZED", &first(11), 12, json!({}));
    let mut t12 = evaluate_servicing_loan(&l12).unwrap();
    let shift = 50_000;
    t12.summary.total_paid_principal_cents += shift;
    t12.summary.total_paid_cents += shift;
    t12.summary.unallocated_overpayment_cents = (t12.summary.unallocated_overpayment_cents - shift).max(0);
    t12.highlights.overpayment_cents = t12.summary.unallocated_overpayment_cents;
    let c12 = verify_servicing_report_invariants(&l12, &t12).unwrap();
    assert_eq!(c12.status, "INVARIANT_FAILED", "paid-off dropped credit must fail");
}
