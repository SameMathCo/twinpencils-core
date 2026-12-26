//! Regression, randomized sweep, and tamper-killer suite for Issue #157:
//! When an interest credit (`interestAdjustments` or `FORGIVE { interestCents }`)
//! covers all remaining principal, set-aside, and accrued interest with zero unpaid fees,
//! the loan closes paid-in-full on that date across all 3 models, stops accruing interest,
//! sends later AutoPay payments to `unallocatedOverpaymentCents`, and certifies cleanly.

use serde_json::{json, Value};
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::servicing::{evaluate_servicing_loan, ServicingLoanInput};

const MODELS: [&str; 3] = ["DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE", "AMORTIZED"];

fn loan(model: &str, snapshot: &str, paid: usize, short: i64, more: Value) -> ServicingLoanInput {
    let mut x = json!({
        "id": "rest-157",
        "name": "rest-157",
        "startDate": "2025-01-15",
        "snapshotDate": "2025-01-15",
        "principalCents": 1_000_000,
        "annualRateBps": 1200,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": model,
        "convention": "THIRTY_360",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
    });
    let bills = serde_json::to_value(
        evaluate_servicing_loan(&serde_json::from_value(x.clone()).unwrap()).unwrap(),
    )
    .unwrap()["bills"]
        .clone();
    let mut deposits: Vec<Value> = (0..paid)
        .map(|i| {
            json!({
                "id": format!("P{}", i + 1),
                "effectiveDate": bills[i]["dueDate"],
                "amountCents": bills[i]["totalDueCents"].as_i64().unwrap() - if i + 1 == paid { short } else { 0 }
            })
        })
        .collect();
    let mut more = more.as_object().unwrap().clone();
    if let Some(extra) = more.remove("extra") {
        deposits.push(extra);
    }
    let o = x.as_object_mut().unwrap();
    o.insert("snapshotDate".into(), json!(snapshot));
    o.insert("deposits".into(), json!(deposits));
    o.extend(more);
    serde_json::from_value(x).unwrap_or_else(|e| panic!("{model}: {e}"))
}

fn credit(day: &str, cents: i64) -> Value {
    json!({"interestAdjustments": [{"id": "goodwill", "effectiveDate": day, "amountCents": -cents}]})
}

fn state(l: &ServicingLoanInput) -> (i64, i64, usize, bool, String) {
    let c = certify_servicing_loan(l).unwrap();
    let r = serde_json::to_value(evaluate_servicing_loan(l).unwrap()).unwrap();
    let late = r["bills"]
        .as_array()
        .unwrap()
        .iter()
        .map(|b| b["daysPastDue"].as_i64().unwrap_or(0))
        .max()
        .unwrap_or(0);
    let open = r["bills"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|b| b["remainingDueCents"].as_i64().unwrap_or(0) > 0)
        .count();
    (
        r["summary"]["payoffQuoteCents"].as_i64().unwrap(),
        late,
        open,
        r["highlights"]["isPaidInFull"].as_bool().unwrap(),
        c.status,
    )
}

fn paid() -> (i64, i64, usize, bool, String) {
    (0, 0, 0, true, "CERTIFIED".into())
}

#[test]
fn issue_157_40_credit_closes_loan_owing_25_21() {
    for m in MODELS {
        for day in ["2026-02-10", "2026-04-15"] {
            assert_eq!(state(&loan(m, day, 12, 2_500, credit("2026-02-10", 4_000))), paid(), "{m} {day}");
            let mut with_flag = credit("2026-02-10", 4_000);
            with_flag["interestAdjustmentCreditToPrincipal"] = json!(true);
            assert_eq!(state(&loan(m, day, 12, 2_500, with_flag)), paid(), "{m} {day} flag=true");
        }
    }
}

#[test]
fn issue_157_exact_credit_closes_and_stops_interest() {
    for m in MODELS {
        for day in ["2026-02-10", "2026-04-15"] {
            assert_eq!(state(&loan(m, day, 12, 2_500, credit("2026-02-10", 2_521))), paid(), "{m} {day}");
        }
    }
}

#[test]
fn issue_157_forgive_interest_closes_loan() {
    let more = json!({"changes": [{"type": "FORGIVE", "id": "F", "effectiveDate": "2026-02-10", "interestCents": 4_000}]});
    for m in MODELS {
        assert_eq!(state(&loan(m, "2026-04-15", 12, 2_500, more.clone())), paid(), "{m}");
    }
}

#[test]
fn issue_157_mid_loan_credit_closes_all_models() {
    for m in MODELS {
        for day in ["2025-11-20", "2026-02-15"] {
            assert_eq!(state(&loan(m, day, 10, 0, credit("2025-11-20", 190_000))), paid(), "{m} {day}");
        }
    }
}

#[test]
fn issue_157_subsequent_autopay_belongs_to_borrower() {
    for m in MODELS {
        let mut more = credit("2026-02-10", 4_000);
        more["extra"] = json!({"id": "AUTOPAY", "effectiveDate": "2026-03-01", "amountCents": 100});
        let l = loan(m, "2026-04-15", 12, 2_500, more);
        assert_eq!(evaluate_servicing_loan(&l).unwrap().summary.unallocated_overpayment_cents, 100, "{m}");
        assert_eq!(state(&l), paid(), "{m}");
    }
}

#[test]
fn issue_157_smaller_credit_stays_open_and_fee_is_not_paid_by_credit() {
    for m in MODELS {
        assert_eq!(
            state(&loan(m, "2026-04-15", 12, 2_500, credit("2026-02-10", 2_400))),
            (175, 90, 1, false, "CERTIFIED".into()),
            "{m}"
        );
        let mut more = credit("2026-02-10", 4_000);
        more["fees"] = json!([{"id": "LATE", "effectiveDate": "2026-01-30", "amountCents": 1_500, "kind": "LATE"}]);
        let s = state(&loan(m, "2026-02-10", 12, 2_500, more.clone()));
        assert_eq!((s.0, s.3), (1_500, false), "{m}");

        // Waiving the fee later unlocks closure by the existing credit
        more["fees"][0]["waivedDate"] = json!("2026-03-01");
        let after_waive = state(&loan(m, "2026-04-15", 12, 2_500, more));
        assert_eq!(after_waive, paid(), "{m} after fee waiver");
    }
}

#[test]
fn issue_157_forgive_remaining_still_closes_cleanly() {
    let more = json!({"changes": [{"type": "FORGIVE", "id": "F", "effectiveDate": "2026-02-10", "forgiveRemaining": true}]});
    for m in MODELS {
        for day in ["2026-02-10", "2026-04-15"] {
            assert_eq!(state(&loan(m, day, 12, 2_500, more.clone())), paid(), "{m} {day}");
        }
    }
}

#[test]
fn issue_157_randomized_full_credit_sweep_450_loans() {
    let mut seed = 157_2026u64;
    let mut next = |lo: u64, hi: u64| -> u64 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        lo + ((seed >> 33) % (hi - lo + 1))
    };
    let mut checked = 0usize;
    for i in 0..150usize {
        let prin = (next(20, 200) * 10_000) as i64;
        let rate_bps = next(400, 2000) as i64;
        let term = [6u32, 12, 18][next(0, 2) as usize];
        let paid_bills = next(1, term as u64) as usize;
        let cr_offset_days = next(1, 35) as i64;
        let snap_offset_days = cr_offset_days + next(0, 90) as i64;
        let extra_cr = (next(0, 500) * 100) as i64;
        let short = if paid_bills == term as usize { next(100, 5_000) as i64 } else { 0 };
        for m in MODELS {
            let base: ServicingLoanInput = serde_json::from_value(json!({
                "id": format!("R157-{m}-{i}"),
                "name": format!("R157-{m}-{i}"),
                "startDate": "2025-01-15",
                "snapshotDate": "2025-01-15",
                "principalCents": prin,
                "annualRateBps": rate_bps,
                "termMonths": term,
                "billingModel": m,
                "convention": "THIRTY_360",
                "roundingMode": "ROUND_HALF_UP",
                "allocationStrategy": "FIFO",
            }))
            .unwrap();
            let sched = evaluate_servicing_loan(&base).unwrap();
            let last_due_str = &sched.bills[paid_bills - 1].due_date;
            let last_due = twinpencils_core::date::Ymd::parse(last_due_str).unwrap();
            let cr_day = last_due.add_days(cr_offset_days);
            let snap_day = last_due.add_days(snap_offset_days);
            let deposits: Vec<Value> = sched.bills[..paid_bills]
                .iter()
                .enumerate()
                .map(|(k, b)| {
                    json!({
                        "id": format!("P{}", k + 1),
                        "effectiveDate": b.due_date,
                        "amountCents": b.total_due_cents - if k + 1 == paid_bills { short } else { 0 }
                    })
                })
                .collect();
            let mut at_cr_v = serde_json::to_value(&base).unwrap();
            at_cr_v["snapshotDate"] = json!(cr_day.to_iso());
            at_cr_v["deposits"] = json!(deposits);
            let owed_on_cr = evaluate_servicing_loan(&serde_json::from_value(at_cr_v.clone()).unwrap())
                .unwrap()
                .summary
                .payoff_quote_cents;
            if owed_on_cr <= 0 {
                continue;
            }
            at_cr_v["snapshotDate"] = json!(snap_day.to_iso());
            at_cr_v["interestAdjustments"] = json!([{
                "id": "CR",
                "effectiveDate": cr_day.to_iso(),
                "amountCents": -(owed_on_cr + extra_cr)
            }]);
            let l: ServicingLoanInput = serde_json::from_value(at_cr_v).unwrap();
            let s = state(&l);
            assert_eq!(s, paid(), "{m} loan {i} cr={cr_day} snap={snap_day} owed={owed_on_cr} extra={extra_cr}");
            checked += 1;
        }
    }
    assert!(checked >= 400, "expected >= 400 loans checked, got {checked}");
}

#[test]
fn issue_157_tamper_killer_rejects_zero_payoff_open_loan() {
    let l = loan("DAILY_SIMPLE_INTEREST", "2026-04-15", 12, 2_500, credit("2026-02-10", 4_000));
    let mut tampered = evaluate_servicing_loan(&l).unwrap();
    tampered.highlights.is_paid_in_full = false;
    tampered.highlights.days_past_due = 90;
    tampered.summary.remaining_principal_cents = 2_500;
    tampered.summary.unused_interest_credit_cents = 2_500;
    tampered.summary.payoff_quote_cents = 0;
    tampered.summary.unpaid_fees_cents = 0;
    let cert = verify_servicing_report_invariants(&l, &tampered).unwrap();
    assert_eq!(cert.status, "INVARIANT_FAILED", "open $0-payoff loan must fail certification");
}
