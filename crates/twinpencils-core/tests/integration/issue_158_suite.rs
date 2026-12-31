//! Regression and randomized handoff parity suite for Issue #158:
//! `closingSnapshot -> opening` mid-month handoffs after refunds, set-asides,
//! extra-principal-by-days, or missed bills must be accepted, preserve exact
//! `pastDueSince` days past due, clamp bill parts to `remainingCents`, and keep
//! payoff quotes bit-exact across ALL 3 models and multiple day-count conventions.

use serde_json::{json, Value};
use twinpencils_core::formal_proofs::certify_servicing_loan;
use twinpencils_core::servicing::{evaluate_servicing_loan, ServicingLoanInput};

const MODELS: [&str; 3] = ["DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE", "AMORTIZED"];

fn input(model: &str, day: &str, more: &Value) -> ServicingLoanInput {
    let mut x = json!({
        "id": "hand-off",
        "name": "hand-off",
        "startDate": "2026-01-01",
        "snapshotDate": day,
        "principalCents": 1_000_000,
        "annualRateBps": 1200,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": model,
        "convention": "THIRTY_360",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
    });
    x.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    serde_json::from_value(x).unwrap_or_else(|e| panic!("{model}: {e}"))
}

fn report(l: &ServicingLoanInput) -> Value {
    serde_json::to_value(evaluate_servicing_loan(l).unwrap_or_else(|e| panic!("refused: {e}"))).unwrap()
}

fn stays(model: &str, day: &str, more: &Value) -> Value {
    report(&input(model, day, more))
}

fn moved(model: &str, day: &str, more: &Value, later: &str, deposits: Value) -> ServicingLoanInput {
    let order = more.get("allocationStrategy").cloned().unwrap_or(json!("FIFO"));
    let conv = more.get("convention").cloned().unwrap_or(json!("THIRTY_360"));
    input(
        model,
        later,
        &json!({
            "startDate": day,
            "opening": stays(model, day, more)["closingSnapshot"],
            "deposits": deposits,
            "allocationStrategy": order,
            "convention": conv,
        }),
    )
}

fn pay(day: &str, cents: i64) -> Value {
    json!({"id": format!("{day} {cents}"), "effectiveDate": day, "amountCents": cents})
}

fn pay_and_refund(day: &str, back_on: &str, back: i64) -> Value {
    let mut p = pay(day, 88_849);
    p["refunds"] = json!([{"id": "R", "effectiveDate": back_on, "amountCents": back}]);
    p
}

fn late_loan() -> Value {
    json!({"deposits": [pay_and_refund("2026-05-01", "2026-05-10", 40_000)]})
}

fn given_back() -> Value {
    json!({"deposits": [pay("2026-02-01", 88_849), pay_and_refund("2026-03-01", "2026-04-20", 88_849), pay("2026-04-01", 88_849)]})
}

fn moves(model: &str) -> Vec<(&'static str, Value)> {
    let on_time = [pay("2026-02-01", 88_849), pay("2026-03-01", 88_849)];
    let with = |more: Vec<Value>| [on_time.to_vec(), more].concat();
    let mut extra = pay("2026-04-20", 40_000);
    extra["applyTo"] = json!(["PRINCIPAL"]);
    if model == "MONTHLY_ON_BALANCE" {
        extra["extraPrincipalRule"] = json!("BY_DAYS");
    }
    vec![
        ("a refund", json!({"deposits": with(vec![pay_and_refund("2026-04-01", "2026-04-20", 40_000)])})),
        ("set aside", json!({"deposits": with(vec![pay("2026-04-01", 88_849)]), "changes": [{"id": "S", "type": "SET_ASIDE", "effectiveDate": "2026-04-20", "principalCents": 40_000}]})),
        ("extra to principal, by days", json!({"deposits": with(vec![pay("2026-04-01", 88_849), extra])})),
    ]
}

#[test]
fn issue_158_late_loan_with_refund_can_be_handed_over() {
    for m in MODELS {
        let (before, after) = (
            stays(m, "2026-05-20", &late_loan()),
            report(&moved(m, "2026-05-20", &late_loan(), "2026-05-20", json!([]))),
        );
        assert_eq!(after["summary"]["payoffQuoteCents"], before["summary"]["payoffQuoteCents"], "{m}");
        assert_eq!(after["highlights"]["daysPastDue"], before["highlights"]["daysPastDue"], "{m}");
    }
}

#[test]
fn issue_158_unpaid_bill_parts_never_exceed_remaining() {
    for m in MODELS {
        for b in stays(m, "2026-05-20", &late_loan())["closingSnapshot"]["unpaidBills"]
            .as_array()
            .unwrap()
        {
            let n = |k: &str| b[k].as_i64().unwrap_or(0);
            assert!(
                n("remainingPrincipalCents") + n("remainingInterestCents") <= n("remainingCents"),
                "{m} {b}"
            );
        }
    }
}

#[test]
fn issue_158_reopened_bill_keeps_past_due_since_after_handoff() {
    for m in MODELS {
        assert_eq!(stays(m, "2026-04-25", &given_back())["highlights"]["daysPastDue"], 5, "{m}");
        for (later, late) in [("2026-04-25", 5), ("2026-05-01", 11), ("2026-06-10", 51)] {
            assert_eq!(
                report(&moved(m, "2026-04-25", &given_back(), later, json!([])))["highlights"]["daysPastDue"],
                late,
                "{m} {later}"
            );
        }
    }
}

#[test]
fn issue_158_monthly_on_balance_exact_across_handoff() {
    for (name, more) in moves("MONTHLY_ON_BALANCE") {
        for later in ["2026-04-25", "2026-05-01", "2026-05-15"] {
            let after = report(&moved("MONTHLY_ON_BALANCE", "2026-04-25", &more, later, json!([])));
            assert_eq!(
                after["summary"]["payoffQuoteCents"],
                stays("MONTHLY_ON_BALANCE", later, &more)["summary"]["payoffQuoteCents"],
                "{name} {later}"
            );
        }
    }
}

#[test]
fn issue_158_amortized_exact_when_older_bill_is_open() {
    let missed = json!({"allocationStrategy": "LIFO", "deposits": [pay("2026-02-01", 88_849), pay("2026-04-01", 88_849)]});
    for (name, more) in [("given back", given_back()), ("missed", missed)] {
        for later in ["2026-04-25", "2026-05-01", "2026-05-15"] {
            let after = report(&moved("AMORTIZED", "2026-04-25", &more, later, json!([])));
            assert_eq!(
                after["summary"]["payoffQuoteCents"],
                stays("AMORTIZED", later, &more)["summary"]["payoffQuoteCents"],
                "{name} {later}"
            );
        }
    }
}

#[test]
fn issue_158_dsi_and_mob_certify_after_handoff_and_payments() {
    for ((name, daily), (_, more)) in moves("DAILY_SIMPLE_INTEREST").into_iter().zip(moves("MONTHLY_ON_BALANCE")) {
        let after = report(&moved("DAILY_SIMPLE_INTEREST", "2026-04-25", &daily, "2026-05-15", json!([])));
        assert_eq!(
            after["summary"]["payoffQuoteCents"],
            stays("DAILY_SIMPLE_INTEREST", "2026-05-15", &daily)["summary"]["payoffQuoteCents"],
            "{name}"
        );
        let l = moved(
            "MONTHLY_ON_BALANCE",
            "2026-04-25",
            &more,
            "2026-06-20",
            json!([pay("2026-05-01", 88_849), pay("2026-06-01", 88_849)]),
        );
        let c = certify_servicing_loan(&l).unwrap();
        assert_eq!(c.status, "CERTIFIED", "{name}: {:?}", c.invariants);
    }
}

#[test]
fn issue_158_multi_convention_mid_month_refund_handoff_exact() {
    let convs = ["THIRTY_360", "ACTUAL_365", "ACTUAL_360", "ACTUAL_ACTUAL"];
    for conv in convs {
        for model in MODELS {
            // Test both a 28-day Feb period (handoff 2026-02-20) and a 31-day Mar period (handoff 2026-03-20)
            for (rf_date, hd, later_dates) in [
                ("2026-02-12", "2026-02-20", ["2026-02-20", "2026-02-24", "2026-03-01", "2026-03-15"]),
                ("2026-03-11", "2026-03-20", ["2026-03-20", "2026-03-25", "2026-04-01", "2026-04-15"]),
            ] {
                let base_in: ServicingLoanInput = serde_json::from_value(json!({
                    "id": "mc",
                    "name": "mc",
                    "startDate": "2026-01-01",
                    "snapshotDate": "2026-01-01",
                    "principalCents": 1_000_000,
                    "annualRateBps": 1200,
                    "termMonths": 12,
                    "billingModel": model,
                    "convention": conv,
                    "roundingMode": "ROUND_HALF_UP",
                    "allocationStrategy": "FIFO",
                }))
                .unwrap();
                let b0 = evaluate_servicing_loan(&base_in).unwrap().bills[0].total_due_cents;
                let dep_date = if rf_date.starts_with("2026-02") { "2026-02-01" } else { "2026-03-01" };
                let mut deps = vec![pay("2026-02-01", b0)];
                if dep_date == "2026-03-01" {
                    deps.push(json!({
                        "id": "P2",
                        "effectiveDate": "2026-03-01",
                        "amountCents": b0,
                        "refunds": [{"id": "R1", "effectiveDate": rf_date, "amountCents": 40_000}]
                    }));
                } else {
                    deps[0]["refunds"] = json!([{"id": "R1", "effectiveDate": rf_date, "amountCents": 40_000}]);
                }
                let more = json!({"convention": conv, "deposits": deps});
                for later in later_dates {
                    let b_rep = stays(model, later, &more);
                    let a_rep = report(&moved(model, hd, &more, later, json!([])));
                    assert_eq!(
                        a_rep["summary"]["payoffQuoteCents"], b_rep["summary"]["payoffQuoteCents"],
                        "{conv} {model} rf={rf_date} hd={hd} later={later}"
                    );
                    assert_eq!(
                        a_rep["highlights"]["daysPastDue"], b_rep["highlights"]["daysPastDue"],
                        "{conv} {model} DPD rf={rf_date} hd={hd} later={later}"
                    );
                }
            }
        }
    }
}

#[test]
fn issue_158_randomized_handoff_sweep_450_loans() {
    let mut seed = 158_2026u64;
    let mut next = |lo: u64, hi: u64| -> u64 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        lo + ((seed >> 33) % (hi - lo + 1))
    };
    let convs = ["THIRTY_360", "ACTUAL_365", "ACTUAL_360", "ACTUAL_ACTUAL"];
    let mut checked = 0usize;
    for i in 0..150usize {
        let prin = (next(40, 200) * 10_000) as i64;
        let rate_bps = next(500, 1800) as i64;
        let conv = convs[next(0, 3) as usize];
        let kind = next(0, 3); // 0=refund, 1=set_aside, 2=extra_by_days, 3=missed_lifo
        let paid_m = next(2, 5) as usize;
        let rf_day = next(3, 18);
        let hd_day = next(rf_day, 27);
        let later_offset = next(0, 45) as i64;

        for model in MODELS {
            let base: ServicingLoanInput = serde_json::from_value(json!({
                "id": format!("R158-{model}-{i}"),
                "name": format!("R158-{model}-{i}"),
                "startDate": "2026-01-01",
                "snapshotDate": "2026-01-01",
                "principalCents": prin,
                "annualRateBps": rate_bps,
                "termMonths": 12,
                "billingModel": model,
                "convention": conv,
                "roundingMode": "ROUND_HALF_UP",
                "allocationStrategy": if kind == 3 { "LIFO" } else { "FIFO" },
            }))
            .unwrap();
            let sched = evaluate_servicing_loan(&base).unwrap();
            let mut deps: Vec<Value> = Vec::new();
            let mut changes: Vec<Value> = Vec::new();
            for (m, b) in sched.bills.iter().enumerate().take(paid_m) {
                if kind == 3 && m == paid_m - 2 {
                    continue;
                }
                deps.push(pay(&b.due_date, b.total_due_cents));
            }
            let anchor_due = twinpencils_core::date::Ymd::parse(&sched.bills[paid_m - 1].due_date).unwrap();
            let rf_ymd = anchor_due.add_days(rf_day as i64);
            let hd_ymd = anchor_due.add_days(hd_day as i64);
            let later_ymd = hd_ymd.add_days(later_offset);
            let amt = (next(10, 40) * 1000) as i64;
            match kind {
                0 => {
                    let target = deps.len() - if next(0, 1) == 0 { 1 } else { 2.min(deps.len()) };
                    let cap = deps[target]["amountCents"].as_i64().unwrap();
                    let r_amt = amt.min(cap);
                    deps[target]["refunds"] = json!([{"id": "R1", "effectiveDate": rf_ymd.to_iso(), "amountCents": r_amt}]);
                }
                1 => {
                    changes.push(json!({"id": "SA", "type": "SET_ASIDE", "effectiveDate": rf_ymd.to_iso(), "principalCents": amt}));
                }
                2 => {
                    let mut ex = pay(&rf_ymd.to_iso(), amt);
                    ex["applyTo"] = json!(["PRINCIPAL"]);
                    if model == "MONTHLY_ON_BALANCE" {
                        ex["extraPrincipalRule"] = json!("BY_DAYS");
                    }
                    deps.push(ex);
                }
                _ => {}
            }
            let mut full_v = serde_json::to_value(&base).unwrap();
            full_v["snapshotDate"] = json!(hd_ymd.to_iso());
            full_v["deposits"] = json!(deps);
            full_v["changes"] = json!(changes);
            let full_hd: ServicingLoanInput = serde_json::from_value(full_v.clone()).unwrap();
            let snap_hd = evaluate_servicing_loan(&full_hd).unwrap();

            full_v["snapshotDate"] = json!(later_ymd.to_iso());
            let full_later: ServicingLoanInput = serde_json::from_value(full_v.clone()).unwrap();
            let rep_later = evaluate_servicing_loan(&full_later).unwrap();

            let mut moved_v = json!({
                "id": format!("M158-{model}-{i}"),
                "name": format!("M158-{model}-{i}"),
                "startDate": hd_ymd.to_iso(),
                "snapshotDate": later_ymd.to_iso(),
                "principalCents": prin,
                "annualRateBps": rate_bps,
                "termMonths": 12,
                "billingModel": model,
                "convention": conv,
                "roundingMode": "ROUND_HALF_UP",
                "allocationStrategy": if kind == 3 { "LIFO" } else { "FIFO" },
                "opening": snap_hd.closing_snapshot,
                "deposits": [],
            });
            let moved_in: ServicingLoanInput = serde_json::from_value(moved_v.take()).unwrap();
            let rep_moved = evaluate_servicing_loan(&moved_in)
                .unwrap_or_else(|e| panic!("refused {model} {conv} i={i} kind={kind}: {e}"));
            assert_eq!(
                rep_moved.highlights.days_past_due, rep_later.highlights.days_past_due,
                "DPD drift {model} {conv} i={i} kind={kind} hd={hd_ymd} later={later_ymd}"
            );
            assert_eq!(
                rep_moved.summary.payoff_quote_cents, rep_later.summary.payoff_quote_cents,
                "payoff drift {model} {conv} i={i} kind={kind} rf={rf_ymd} hd={hd_ymd} later={later_ymd}"
            );
            let cert = certify_servicing_loan(&moved_in).unwrap();
            assert_eq!(
                cert.status, "CERTIFIED",
                "cert failed {model} {conv} i={i} kind={kind}: {:?}",
                cert.invariants.iter().filter(|inv| !inv.passed).collect::<Vec<_>>()
            );
            checked += 1;
        }
    }
    assert_eq!(checked, 450);
}
