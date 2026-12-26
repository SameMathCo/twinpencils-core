use serde_json::{json, Value};
use twinpencils_core::formal_proofs::verify_servicing_report_invariants;
use twinpencils_core::servicing::{evaluate_servicing_loan, ServicingEvaluationReport, ServicingLoanInput};

const MODELS: [&str; 3] = ["DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE", "AMORTIZED"];
const CONVENTIONS: [&str; 4] = ["THIRTY_360", "THIRTY_360_US", "ACTUAL_365", "ACTUAL_360"];

fn pay(id: &str, day: &str, amount_cents: i64) -> Value {
    json!({ "id": id, "effectiveDate": day, "amountCents": amount_cents })
}

fn eval_cert(input: &ServicingLoanInput) -> ServicingEvaluationReport {
    let r = evaluate_servicing_loan(input).expect("evaluate_servicing_loan failed");
    let cert = verify_servicing_report_invariants(input, &r).expect("certify failed");
    assert_eq!(cert.invariants.len(), 7, "must always emit strictly 7 invariants");
    assert_eq!(
        cert.status, "CERTIFIED",
        "expected CERTIFIED for {:?} snap={} changes={:?}, got {:?} ({:?})",
        input.billing_model,
        input.snapshot_date,
        input.changes,
        cert.status,
        cert.invariants
            .iter()
            .filter(|i| !i.passed)
            .map(|i| format!("{}: {}", i.id, i.detail))
            .collect::<Vec<_>>()
    );
    r
}

fn base_loan(model: &str, conv: &str, snap: &str, deposits: Vec<Value>, extra: Value) -> ServicingLoanInput {
    let mut v = json!({
        "id": "L",
        "name": "L",
        "startDate": "2026-01-01",
        "snapshotDate": snap,
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "contractPaymentCents": 88_849,
        "billingModel": model,
        "convention": conv,
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "deposits": deposits,
    });
    if let Value::Object(map) = extra {
        let obj = v.as_object_mut().unwrap();
        for (k, val) in map {
            obj.insert(k, val);
        }
    }
    serde_json::from_value(v).unwrap()
}

#[test]
fn issue_189_all_six_rows_and_two_more_cases() {
    let paid = vec![pay("F", "2026-02-01", 88_849), pay("M", "2026-03-01", 88_849)];
    let modify = json!({
        "id": "C",
        "effectiveDate": "2026-03-10",
        "type": "MODIFY",
        "firstDueDate": "2026-04-01",
        "payments": 10
    });
    let rows: Vec<(&str, Vec<Value>, i64)> = vec![
        ("rate 6% RECALCULATE", vec![json!({"id": "R", "type": "RATE", "effectiveDate": "2026-03-16", "annualRatePct": 6, "payment": "RECALCULATE"})], 847_826),
        ("forgive $1,000", vec![json!({"id": "G", "type": "FORGIVE", "effectiveDate": "2026-03-16", "principalCents": 100_000})], 749_430),
        ("rate 6% KEEP", vec![json!({"id": "R", "type": "RATE", "effectiveDate": "2026-03-16", "annualRatePct": 6, "payment": "KEEP"})], 847_826),
        ("suspend 03-16..03-26", vec![
            json!({"id": "S", "type": "ACCRUAL_SUSPEND", "effectiveDate": "2026-03-16"}),
            json!({"id": "E", "type": "ACCRUAL_RESUME", "effectiveDate": "2026-03-26"}),
        ], 847_125),
        ("suspend 03-06..03-26", vec![
            json!({"id": "S", "type": "ACCRUAL_SUSPEND", "effectiveDate": "2026-03-06"}),
            json!({"id": "E", "type": "ACCRUAL_RESUME", "effectiveDate": "2026-03-26"}),
        ], 844_320),
        ("nothing", vec![], 849_930),
    ];

    for (name, more, expected) in &rows {
        let mut changes = vec![modify.clone()];
        changes.extend(more.clone());
        let am = eval_cert(&base_loan("AMORTIZED", "THIRTY_360", "2026-04-01", paid.clone(), json!({ "changes": changes })));
        let dsi = eval_cert(&base_loan("DAILY_SIMPLE_INTEREST", "THIRTY_360", "2026-04-01", paid.clone(), json!({ "changes": changes })));
        assert!(
            (am.summary.payoff_quote_cents - expected).abs() <= 1,
            "{name}: AMORTIZED got {} expected {}",
            am.summary.payoff_quote_cents,
            expected
        );
        assert!(
            (am.summary.payoff_quote_cents - dsi.summary.payoff_quote_cents).abs() <= 1,
            "{name}: AMORTIZED {} != DSI {}",
            am.summary.payoff_quote_cents,
            dsi.summary.payoff_quote_cents
        );
    }

    // Check rate stamping on post-MODIFY bills (`annualRatePct` must reflect 6%, not stale 12%).
    let am_rate = eval_cert(&base_loan(
        "AMORTIZED",
        "THIRTY_360",
        "2026-03-26",
        paid.clone(),
        json!({
            "changes": [
                modify,
                {"id": "R", "type": "RATE", "effectiveDate": "2026-03-16", "annualRatePct": 6, "payment": "KEEP"}
            ]
        }),
    ));
    let may_bill = am_rate.bills.iter().find(|b| b.due_date == "2026-05-01").expect("May 1 bill");
    assert_eq!(may_bill.annual_rate_bps, 600, "May 1 bill must reflect 6.00% rate");

    // Two more cases: MODIFY before first bill, and MODIFY followed by FREQUENCY.
    let before_first = eval_cert(&base_loan(
        "AMORTIZED",
        "THIRTY_360",
        "2026-02-01",
        vec![],
        json!({
            "changes": [
                {"id": "C", "effectiveDate": "2026-01-10", "type": "MODIFY", "firstDueDate": "2026-02-01", "payments": 12},
                {"id": "R", "type": "RATE", "effectiveDate": "2026-01-16", "annualRatePct": 6, "payment": "RECALCULATE"}
            ]
        }),
    ));
    assert!((before_first.summary.payoff_quote_cents - 1_007_500).abs() <= 1);

    let mod_then_freq = eval_cert(&base_loan(
        "AMORTIZED",
        "THIRTY_360",
        "2026-04-01",
        paid.clone(),
        json!({
            "changes": [
                {"id": "C", "effectiveDate": "2026-03-10", "type": "MODIFY", "firstDueDate": "2026-04-01", "payments": 10},
                {"id": "D", "effectiveDate": "2026-03-16", "type": "FREQUENCY", "paymentFrequency": "SEMI_MONTHLY", "firstDueDate": "2026-04-01"}
            ]
        }),
    ));
    assert!((mod_then_freq.summary.payoff_quote_cents - 849_930).abs() <= 1);

    // MOB (default periodLength: WHOLE) holds the rate at period start (12%) across the transition month,
    // so April 1 shows and takes $84.16 ($25.25 pre-agreement + $58.91 post-agreement), matching the spec.
    let mob_preview = eval_cert(&base_loan(
        "MONTHLY_ON_BALANCE",
        "THIRTY_360",
        "2026-03-26",
        paid.clone(),
        json!({
            "changes": [
                {"id": "C", "effectiveDate": "2026-03-10", "type": "MODIFY", "firstDueDate": "2026-04-01", "payments": 10},
                {"id": "R", "type": "RATE", "effectiveDate": "2026-03-16", "annualRatePct": 6, "payment": "RECALCULATE"}
            ]
        }),
    ));
    let apr_shown = mob_preview.bills.iter().find(|b| b.due_date == "2026-04-01").unwrap();
    assert!((apr_shown.scheduled_interest_cents - 8_416).abs() <= 2, "MOB April 1 shown {}", apr_shown.scheduled_interest_cents);
}

#[test]
fn issue_189_all_conventions_handoff_causality_and_double_modify() {
    let paid = vec![pay("F", "2026-02-01", 88_849), pay("M", "2026-03-01", 88_849)];
    let changes = json!([
        {"id": "C", "effectiveDate": "2026-03-10", "type": "MODIFY", "firstDueDate": "2026-04-01", "payments": 10},
        {"id": "R", "type": "RATE", "effectiveDate": "2026-03-16", "enteredDate": "2026-03-18", "annualRatePct": 6, "payment": "RECALCULATE"}
    ]);
    // All 4 conventions certify cleanly across all 3 models.
    for conv in CONVENTIONS {
        for model in MODELS {
            eval_cert(&base_loan(model, conv, "2026-04-01", paid.clone(), json!({ "changes": changes })));
        }
    }

    // Causality: asKnownOnDate before 2026-03-18 must not see the 6% rate.
    let before_known = eval_cert(&base_loan(
        "AMORTIZED",
        "THIRTY_360",
        "2026-04-01",
        paid.clone(),
        json!({ "changes": changes, "asKnownOnDate": "2026-03-17" }),
    ));
    let after_known = eval_cert(&base_loan(
        "AMORTIZED",
        "THIRTY_360",
        "2026-04-01",
        paid.clone(),
        json!({ "changes": changes, "asKnownOnDate": "2026-03-18" }),
    ));
    assert!((before_known.summary.payoff_quote_cents - 849_930).abs() <= 1);
    assert!((after_known.summary.payoff_quote_cents - 847_826).abs() <= 1);

    // Mid-month handoff matches one-piece evaluation to the exact cent.
    let ch_no_entered = json!([
        {"id": "C", "effectiveDate": "2026-03-10", "type": "MODIFY", "firstDueDate": "2026-04-01", "payments": 10},
        {"id": "R", "type": "RATE", "effectiveDate": "2026-03-16", "annualRatePct": 6, "payment": "KEEP"}
    ]);
    let whole = eval_cert(&base_loan("AMORTIZED", "THIRTY_360", "2026-05-05", paid.clone(), json!({ "changes": ch_no_entered })));
    let first = eval_cert(&base_loan("AMORTIZED", "THIRTY_360", "2026-03-20", paid.clone(), json!({ "changes": ch_no_entered })));
    let second: ServicingLoanInput = serde_json::from_value(json!({
        "id": "L",
        "name": "L",
        "startDate": "2026-03-20",
        "snapshotDate": "2026-05-05",
        "principalCents": first.closing_snapshot.principal_cents,
        "annualRatePct": 6.0,
        "termMonths": first.closing_snapshot.payments_left,
        "contractPaymentCents": first.closing_snapshot.regular_payment_cents,
        "billingModel": "AMORTIZED",
        "convention": "THIRTY_360",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "opening": first.closing_snapshot,
        "deposits": [],
    }))
    .unwrap();
    let second_rep = eval_cert(&second);
    assert_eq!(second_rep.summary.payoff_quote_cents, whole.summary.payoff_quote_cents);

    // Double MODIFY prunes stale mob_forced_by_days cleanly and certifies across all 3 models.
    let dbl = json!([
        {"id": "M1", "effectiveDate": "2026-03-10", "type": "MODIFY", "firstDueDate": "2026-04-15", "payments": 10},
        {"id": "M2", "effectiveDate": "2026-03-20", "type": "MODIFY", "firstDueDate": "2026-05-01", "payments": 9}
    ]);
    for model in MODELS {
        eval_cert(&base_loan(model, "THIRTY_360", "2026-06-01", paid.clone(), json!({ "changes": dbl })));
    }

    // MODIFY + RATE 0% KEEP closes cleanly with 0 payoff.
    let zero_rate = json!([
        {"id": "C", "effectiveDate": "2026-03-10", "type": "MODIFY", "firstDueDate": "2026-04-01", "payments": 10},
        {"id": "R", "type": "RATE", "effectiveDate": "2026-03-16", "annualRatePct": 0, "payment": "KEEP"}
    ]);
    let mut zr_deps = paid;
    let zr_base = base_loan("AMORTIZED", "THIRTY_360", "2026-03-20", zr_deps.clone(), json!({ "changes": zero_rate }));
    let zr_rep = eval_cert(&zr_base);
    zr_deps.push(pay("PAYALL", "2026-03-20", zr_rep.summary.payoff_quote_cents));
    let zr_closed = eval_cert(&base_loan("AMORTIZED", "THIRTY_360", "2026-03-20", zr_deps, json!({ "changes": zero_rate })));
    assert_eq!(zr_closed.summary.payoff_quote_cents, 0);
}

#[test]
fn issue_189_certificate_fixes_and_tamper_killers() {
    let paid = vec![pay("F", "2026-02-01", 88_849), pay("M", "2026-03-01", 88_849)];

    // 1. $900 paid on $888.49 bill then MODIFY certifies, and 1c ba_int/ba_prin tamper fails closed.
    let inp_900 = base_loan(
        "AMORTIZED",
        "THIRTY_360",
        "2026-02-10",
        vec![pay("F", "2026-02-01", 90_000)],
        json!({
            "changes": [{"id": "C", "effectiveDate": "2026-02-10", "type": "MODIFY", "firstDueDate": "2026-03-01", "payments": 11}]
        }),
    );
    let rep_900 = eval_cert(&inp_900);
    assert_eq!(rep_900.summary.payoff_quote_cents, 922_763);
    let mut tampered_ba = rep_900.clone();
    if let Some(t) = tampered_ba.deposit_traces.iter_mut().find(|t| !t.bill_allocations.is_empty()) {
        t.bill_allocations[0].allocated_interest_cents -= 1;
        t.bill_allocations[0].allocated_principal_cents += 1;
    }
    let cert_bad = verify_servicing_report_invariants(&inp_900, &tampered_ba).unwrap();
    assert_eq!(cert_bad.status, "INVARIANT_FAILED", "1c ba_int/ba_prin tamper must fail closed");

    // 2. ON_DUE_DATE waiting payment + MODIFY moving due date 04-01 -> 04-15 certifies across all 3 models.
    let mut on_due_deps = paid.clone();
    on_due_deps.push(pay("X", "2026-03-05", 88_849));
    for model in MODELS {
        for day in ["2026-04-14", "2026-04-15"] {
            eval_cert(&base_loan(
                model,
                "THIRTY_360",
                day,
                on_due_deps.clone(),
                json!({
                    "earlyInstallments": "ON_DUE_DATE",
                    "changes": [{"id": "C", "effectiveDate": "2026-03-10", "type": "MODIFY", "firstDueDate": "2026-04-15", "payments": 10}]
                }),
            ));
        }
    }

    // 3. Tamper killers for the new AMORTIZED post-MODIFY bill interest law.
    let inp_mod_rate = base_loan(
        "AMORTIZED",
        "THIRTY_360",
        "2026-04-01",
        paid,
        json!({
            "changes": [
                {"id": "C", "effectiveDate": "2026-03-10", "type": "MODIFY", "firstDueDate": "2026-04-01", "payments": 10},
                {"id": "R", "type": "RATE", "effectiveDate": "2026-03-16", "annualRatePct": 6, "payment": "KEEP"}
            ]
        }),
    );
    let rep_mod_rate = eval_cert(&inp_mod_rate);

    // Tamper A: double-charge April 1 by +$25.25 (2525 cents).
    let mut bad_apr = rep_mod_rate.clone();
    if let Some(b) = bad_apr.bills.iter_mut().find(|b| b.due_date == "2026-04-01") {
        b.scheduled_interest_cents += 2_525;
        b.scheduled_principal_cents -= 2_525;
    }
    let cert_apr = verify_servicing_report_invariants(&inp_mod_rate, &bad_apr).unwrap();
    assert_eq!(cert_apr.status, "INVARIANT_FAILED", "double-charged April 1 +$25.25 must fail closed");

    // Tamper B: keep May 1 interest at stale 12% instead of 6%.
    let mut bad_may = rep_mod_rate;
    if let Some(b) = bad_may.bills.iter_mut().find(|b| b.due_date == "2026-05-01") {
        b.scheduled_interest_cents += 3_800;
        b.scheduled_principal_cents -= 3_800;
    }
    let cert_may = verify_servicing_report_invariants(&inp_mod_rate, &bad_may).unwrap();
    assert_eq!(cert_may.status, "INVARIANT_FAILED", "stale 12% May 1 bill must fail closed");
}

#[test]
fn issue_189_dep_queue_5000_deposits_and_wake_correctness() {
    let mut deps = Vec::with_capacity(5_000);
    for i in 0..5_000 {
        deps.push(pay(&format!("D{i}"), "2026-01-15", 100));
    }
    let inp: ServicingLoanInput = serde_json::from_value(json!({
        "id": "PERF",
        "name": "PERF",
        "startDate": "2026-01-01",
        "snapshotDate": "2026-01-20",
        "principalCents": 100_000_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": "AMORTIZED",
        "convention": "THIRTY_360",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "earlyInstallments": "ON_DUE_DATE",
        "deposits": deps,
    }))
    .unwrap();
    let rep = evaluate_servicing_loan(&inp).expect("5000-deposit loan should succeed");
    assert_eq!(rep.summary.total_paid_cents + rep.summary.held_early_payments_cents, 500_000);
}

#[test]
fn issue_189_law_sweep_five_seed_regressions() {
    // Helper: pay every bill as asked on its due date and return (deposits, total_paid_cents, last_report).
    fn pay_every_bill_as_asked(base: &Value) -> (Vec<Value>, i64, ServicingEvaluationReport) {
        let mut paid: Vec<Value> = Vec::new();
        let mut day = base["startDate"].as_str().unwrap().to_string();
        let mut inp_val = base.clone();
        inp_val["snapshotDate"] = json!(day);
        inp_val["deposits"] = json!(paid);
        let mut inp: ServicingLoanInput = serde_json::from_value(inp_val).unwrap();
        let mut rep = eval_cert(&inp);
        for k in 0..60 {
            let next_due = rep
                .bills
                .iter()
                .find(|b| b.due_date.as_str() > day.as_str())
                .map(|b| b.due_date.clone());
            let Some(nd) = next_due else { break };
            day = nd;
            let mut now_val = base.clone();
            now_val["snapshotDate"] = json!(day);
            now_val["deposits"] = json!(paid);
            let now_inp: ServicingLoanInput = serde_json::from_value(now_val).unwrap();
            let now_rep = eval_cert(&now_inp);
            let asks = now_rep
                .bills
                .iter()
                .find(|b| b.due_date == day)
                .map(|b| b.remaining_due_cents)
                .unwrap_or(0);
            if asks > 0 {
                paid.push(pay(&format!("P{k}"), &day, asks));
            }
            let mut after_val = base.clone();
            let next_day = chrono_plus_one(&day);
            after_val["snapshotDate"] = json!(next_day);
            after_val["deposits"] = json!(paid);
            inp = serde_json::from_value(after_val).unwrap();
            rep = eval_cert(&inp);
        }
        let tot: i64 = paid.iter().map(|d| d["amountCents"].as_i64().unwrap()).sum();
        (paid, tot, rep)
    }

    fn chrono_plus_one(iso: &str) -> String {
        let parts: Vec<i32> = iso.split('-').map(|s| s.parse().unwrap()).collect();
        let (mut y, mut m, mut d) = (parts[0], parts[1], parts[2]);
        let leap = (y % 4 == 0 && y % 100 != 0) || (y % 400 == 0);
        let dim = match m {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if leap => 29,
            _ => 28,
        };
        d += 1;
        if d > dim {
            d = 1;
            m += 1;
            if m > 12 {
                m = 1;
                y += 1;
            }
        }
        format!("{y:04}-{m:02}-{d:02}")
    }

    // 1. Seed 20261226: AMORTIZED vs DSI FREQUENCY BI_WEEKLY across Feb EOM THIRTY_360_US.
    let mut totals = [0i64; 2];
    for (idx, model) in ["AMORTIZED", "DAILY_SIMPLE_INTEREST"].iter().enumerate() {
        let base = json!({
            "id": "L",
            "name": "L",
            "startDate": "2025-11-30",
            "principalCents": 300_000,
            "annualRatePct": 11.76,
            "termMonths": 15,
            "billingModel": model,
            "convention": "THIRTY_360_US",
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "contractPaymentCents": 21_604,
            "changes": [{
                "type": "FREQUENCY",
                "id": "c",
                "effectiveDate": "2026-03-02",
                "paymentFrequency": "BI_WEEKLY",
                "firstDueDate": "2026-03-30"
            }]
        });
        let (_, tot, last_rep) = pay_every_bill_as_asked(&base);
        assert_eq!(last_rep.summary.payoff_quote_cents, 0, "seed 20261226 {model} must end at $0.00");
        totals[idx] = tot;
    }
    assert!(
        (totals[0] - totals[1]).abs() <= 5,
        "seed 20261226 AMORTIZED ({}) vs DSI ({}) must match within 5c",
        totals[0],
        totals[1]
    );

    // 2. Seed 20261227: MOB THIRTY_360_US MODIFY mid-May -> 05-31 + RATE RECALCULATE.
    {
        let base = json!({
            "id": "L",
            "name": "L",
            "startDate": "2025-01-31",
            "principalCents": 1_140_000,
            "annualRatePct": 7.44,
            "termMonths": 12,
            "billingModel": "MONTHLY_ON_BALANCE",
            "convention": "THIRTY_360_US",
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "contractPaymentCents": 98_872,
            "changes": [
                {"type": "MODIFY", "id": "m1", "effectiveDate": "2025-05-12", "firstDueDate": "2025-05-31", "payments": 10},
                {"type": "RATE", "id": "c2", "effectiveDate": "2025-05-15", "annualRatePct": 6, "payment": "RECALCULATE"}
            ]
        });
        let mut paid: Vec<Value> = Vec::new();
        for (k, d) in ["2025-02-28", "2025-03-31", "2025-04-30"].iter().enumerate() {
            let mut v = base.clone();
            v["snapshotDate"] = json!(d);
            v["deposits"] = json!(paid);
            let r = eval_cert(&serde_json::from_value(v).unwrap());
            let asks = r.bills.iter().find(|b| b.due_date == *d).unwrap().remaining_due_cents;
            paid.push(pay(&format!("P{k}"), d, asks));
        }
        let mut pre_v = base.clone();
        pre_v["snapshotDate"] = json!("2025-05-31");
        pre_v["deposits"] = json!(paid);
        let pre_r = eval_cert(&serde_json::from_value(pre_v).unwrap());
        let bill4 = pre_r.bills.iter().find(|b| b.due_date == "2025-05-31").unwrap();
        let shown_int = bill4.scheduled_interest_cents;
        paid.push(pay("P3", "2025-05-31", bill4.remaining_due_cents));
        let mut post_v = base.clone();
        post_v["snapshotDate"] = json!("2025-05-31");
        post_v["deposits"] = json!(paid);
        let post_r = eval_cert(&serde_json::from_value(post_v).unwrap());
        let taken_int = post_r
            .bills
            .iter()
            .find(|b| b.due_date == "2025-05-31")
            .unwrap()
            .paid_interest_cents;
        // April 30 -> May 31 is one month: 30 days on $8,628.77 at 7.44% (#201, #210).
        assert_eq!(shown_int, 5_350, "seed 20261227 Bill #4 shown interest");
        assert_eq!(taken_int, shown_int, "seed 20261227 Bill #4 shown vs taken interest must match");
    }

    // 3. Seed 20261228: AMORTIZED MODIFY + ACCRUAL_SUSPEND -> mid-month handoff while suspended (incl. double handoff).
    {
        let base = json!({
            "id": "L",
            "name": "L",
            "startDate": "2025-10-02",
            "principalCents": 860_000,
            "annualRatePct": 6.37,
            "termMonths": 15,
            "billingModel": "AMORTIZED",
            "convention": "THIRTY_360",
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "contractPaymentCents": 59_798,
            "changes": [
                {"type": "MODIFY", "id": "m1", "effectiveDate": "2026-01-12", "firstDueDate": "2026-02-02", "payments": 10},
                {"type": "ACCRUAL_SUSPEND", "id": "s", "effectiveDate": "2026-01-15"},
                {"type": "ACCRUAL_RESUME", "id": "r", "effectiveDate": "2026-01-24"}
            ]
        });
        let mut paid: Vec<Value> = Vec::new();
        for (k, d) in ["2025-11-02", "2025-12-02", "2026-01-02", "2026-02-02"].iter().enumerate() {
            let mut v = base.clone();
            v["snapshotDate"] = json!(d);
            v["deposits"] = json!(paid);
            let r = eval_cert(&serde_json::from_value(v).unwrap());
            let asks = r.bills.iter().find(|b| b.due_date == *d).unwrap().remaining_due_cents;
            paid.push(pay(&format!("P{k}"), d, asks));
        }
        let mut whole_v = base.clone();
        whole_v["snapshotDate"] = json!("2026-02-14");
        whole_v["deposits"] = json!(paid);
        let whole_r = eval_cert(&serde_json::from_value(whole_v).unwrap());

        let hand_over = |cur_base: &Value, deps: &[Value], hd: &str| -> (Value, Vec<Value>) {
            let deps_pre: Vec<Value> = deps
                .iter()
                .filter(|d| d["effectiveDate"].as_str().unwrap() <= hd)
                .cloned()
                .collect();
            let mut snap_v = cur_base.clone();
            snap_v["snapshotDate"] = json!(hd);
            snap_v["deposits"] = json!(deps_pre);
            let snap_r = eval_cert(&serde_json::from_value(snap_v).unwrap());
            let opening = snap_r.closing_snapshot.clone();
            let deps_post: Vec<Value> = deps
                .iter()
                .filter(|d| d["effectiveDate"].as_str().unwrap() > hd)
                .cloned()
                .collect();
            let ch_post: Vec<Value> = cur_base["changes"]
                .as_array()
                .unwrap()
                .iter()
                .filter(|c| c["effectiveDate"].as_str().unwrap() > hd)
                .cloned()
                .collect();
            let mut next_v = cur_base.clone();
            next_v["startDate"] = json!(hd);
            next_v["opening"] = serde_json::to_value(&opening).unwrap();
            next_v["changes"] = json!(ch_post);
            next_v["deposits"] = json!(deps_post);
            if let Some(rp) = opening.regular_payment_cents {
                next_v["contractPaymentCents"] = json!(rp);
            }
            (next_v, deps_post)
        };

        // Single handoff on 2026-01-23 -> 2026-02-14
        let (h1_v, _) = hand_over(&base, &paid, "2026-01-23");
        assert_eq!(h1_v["opening"]["currentPeriodSplitDate"], json!("2026-01-23"));
        assert_eq!(h1_v["opening"]["currentPeriodPreSplitInterestCents"], json!(368));
        let mut h1_eval = h1_v.clone();
        h1_eval["snapshotDate"] = json!("2026-02-14");
        let h1_r = eval_cert(&serde_json::from_value(h1_eval).unwrap());
        assert!((h1_r.summary.payoff_quote_cents - whole_r.summary.payoff_quote_cents).abs() <= 2);
        assert!((h1_r.summary.remaining_principal_cents - whole_r.summary.remaining_principal_cents).abs() <= 2);
        assert!(
            (h1_r.summary.projected_final_payment_cents.unwrap_or(0)
                - whole_r.summary.projected_final_payment_cents.unwrap_or(0))
                .abs()
                <= 15
        );

        // Double handoff 2026-01-20 -> 2026-01-23 -> 2026-02-14
        let (d1_v, d1_deps) = hand_over(&base, &paid, "2026-01-20");
        let (mut d2_v, _) = hand_over(&d1_v, &d1_deps, "2026-01-23");
        d2_v["snapshotDate"] = json!("2026-02-14");
        let d2_r = eval_cert(&serde_json::from_value(d2_v).unwrap());
        assert!((d2_r.summary.payoff_quote_cents - whole_r.summary.payoff_quote_cents).abs() <= 2);
        assert!((d2_r.summary.remaining_principal_cents - whole_r.summary.remaining_principal_cents).abs() <= 2);
    }

    // 4. Seed 20261229: AMORTIZED THIRTY_360_US startDate 2025-11-29 MODIFY 2026-03-12 -> 2026-03-29.
    {
        let base = json!({
            "id": "L",
            "name": "L",
            "startDate": "2025-11-29",
            "principalCents": 2_380_000,
            "annualRatePct": 19.72,
            "termMonths": 15,
            "billingModel": "AMORTIZED",
            "convention": "THIRTY_360_US",
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "contractPaymentCents": 180_319,
            "changes": [{
                "type": "MODIFY",
                "id": "c",
                "effectiveDate": "2026-03-12",
                "firstDueDate": "2026-03-29",
                "paymentCents": 144_255,
                "payments": 14
            }]
        });
        let (paid, _, last_r) = pay_every_bill_as_asked(&base);
        assert_eq!(last_r.summary.payoff_quote_cents, 0, "seed 20261229 must end at $0.00");
        let mut mar_v = base.clone();
        mar_v["snapshotDate"] = json!("2026-03-29");
        mar_v["deposits"] = json!(
            paid.iter()
                .filter(|d| d["effectiveDate"].as_str().unwrap() < "2026-03-29")
                .cloned()
                .collect::<Vec<_>>()
        );
        eval_cert(&serde_json::from_value(mar_v).unwrap());
    }

    // 5. Seed 20261230: DSI THIRTY_360_US MODIFY mid-May -> 05-31 + RATE RECALCULATE (bill display & handoff).
    {
        let base = json!({
            "id": "L",
            "name": "L",
            "startDate": "2025-01-31",
            "principalCents": 870_000,
            "annualRatePct": 13.49,
            "termMonths": 9,
            "billingModel": "DAILY_SIMPLE_INTEREST",
            "convention": "THIRTY_360_US",
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "contractPaymentCents": 102_181,
            "changes": [
                {"type": "MODIFY", "id": "m1", "effectiveDate": "2025-05-05", "firstDueDate": "2025-05-31", "payments": 10},
                {"type": "RATE", "id": "c2", "effectiveDate": "2025-05-07", "annualRatePct": 13, "payment": "RECALCULATE"}
            ]
        });
        let mut paid: Vec<Value> = Vec::new();
        for (k, d) in ["2025-02-28", "2025-03-31", "2025-04-30"].iter().enumerate() {
            let mut v = base.clone();
            v["snapshotDate"] = json!(d);
            v["deposits"] = json!(paid);
            let r = eval_cert(&serde_json::from_value(v).unwrap());
            let asks = r.bills.iter().find(|b| b.due_date == *d).unwrap().remaining_due_cents;
            paid.push(pay(&format!("P{k}"), d, asks));
        }
        let mut pre_v = base.clone();
        pre_v["snapshotDate"] = json!("2025-05-31");
        pre_v["deposits"] = json!(paid);
        let pre_r = eval_cert(&serde_json::from_value(pre_v).unwrap());
        let bill4 = pre_r.bills.iter().find(|b| b.due_date == "2025-05-31").unwrap();
        let shown_int = bill4.scheduled_interest_cents;
        paid.push(pay("P3", "2025-05-31", bill4.remaining_due_cents));
        let mut post_v = base.clone();
        post_v["snapshotDate"] = json!("2025-05-31");
        post_v["deposits"] = json!(paid);
        let post_r = eval_cert(&serde_json::from_value(post_v).unwrap());
        let taken_int = post_r
            .bills
            .iter()
            .find(|b| b.due_date == "2025-05-31")
            .unwrap()
            .paid_interest_cents;
        // May 7 -> May 31 is 23 days at 13% on $5,896.70, after 7 days at 13.49% (#201, #210).
        assert_eq!(shown_int, 6_445, "seed 20261230 Bill #4 shown interest");
        assert_eq!(taken_int, shown_int, "seed 20261230 Bill #4 shown vs taken interest must match");

        // Handoff 2025-05-06 -> seen 2025-06-10
        let mut whole_v = base.clone();
        whole_v["snapshotDate"] = json!("2025-06-10");
        whole_v["deposits"] = json!(paid);
        let whole_r = eval_cert(&serde_json::from_value(whole_v).unwrap());

        let deps_pre: Vec<Value> = paid
            .iter()
            .filter(|d| d["effectiveDate"].as_str().unwrap() <= "2025-05-06")
            .cloned()
            .collect();
        let mut snap_v = base.clone();
        snap_v["snapshotDate"] = json!("2025-05-06");
        snap_v["deposits"] = json!(deps_pre);
        let opening = eval_cert(&serde_json::from_value(snap_v).unwrap()).closing_snapshot;
        let deps_post: Vec<Value> = paid
            .iter()
            .filter(|d| d["effectiveDate"].as_str().unwrap() > "2025-05-06")
            .cloned()
            .collect();
        let ch_post: Vec<Value> = base["changes"]
            .as_array()
            .unwrap()
            .iter()
            .filter(|c| c["effectiveDate"].as_str().unwrap() > "2025-05-06")
            .cloned()
            .collect();
        let mut h_v = base.clone();
        h_v["startDate"] = json!("2025-05-06");
        h_v["snapshotDate"] = json!("2025-06-10");
        h_v["opening"] = serde_json::to_value(&opening).unwrap();
        h_v["changes"] = json!(ch_post);
        h_v["deposits"] = json!(deps_post);
        if let Some(rp) = opening.regular_payment_cents {
            h_v["contractPaymentCents"] = json!(rp);
        }
        let h_r = eval_cert(&serde_json::from_value(h_v).unwrap());
        assert!((h_r.summary.payoff_quote_cents - whole_r.summary.payoff_quote_cents).abs() <= 2);
        assert!((h_r.summary.remaining_principal_cents - whole_r.summary.remaining_principal_cents).abs() <= 2);
        assert!(
            (h_r.summary.projected_final_payment_cents.unwrap_or(0)
                - whole_r.summary.projected_final_payment_cents.unwrap_or(0))
                .abs()
                <= 15
        );
    }
}
