//! Regression and randomized property suite for Issue #153:
//! Refunds after a loan payoff across DAILY_SIMPLE_INTEREST, MONTHLY_ON_BALANCE, and AMORTIZED.

use serde_json::{json, Value};
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::servicing::{evaluate_servicing_loan, ServicingLoanInput};

const MODELS: [&str; 3] = ["DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE", "AMORTIZED"];
const BILL: i64 = 88_849;

fn pay(id: &str, day: &str, cents: i64) -> Value {
    json!({"id": id, "effectiveDate": day, "amountCents": cents})
}

fn with_refund(mut deposit: Value, day: &str, cents: i64) -> Value {
    if cents > 0 {
        deposit["refunds"] = json!([{"id": "back", "effectiveDate": day, "amountCents": cents}]);
    }
    deposit
}

fn input(model: &str, snapshot: &str, deposits: Vec<Value>, more: Value) -> ServicingLoanInput {
    let mut x = json!({
        "id": "loan", "name": "loan", "startDate": "2026-01-01", "snapshotDate": snapshot,
        "principalCents": 1_000_000, "annualRateBps": 1200, "annualRatePct": 12.0, "termMonths": 12,
        "billingModel": model, "allocationStrategy": "FIFO",
        "convention": "THIRTY_360", "roundingMode": "ROUND_HALF_UP", "deposits": deposits,
    });
    x.as_object_mut().unwrap().extend(more.as_object().unwrap().clone());
    serde_json::from_value(x).unwrap_or_else(|e| panic!("{model}: {e}"))
}

fn report(x: &ServicingLoanInput) -> Value {
    serde_json::to_value(evaluate_servicing_loan(x).unwrap()).unwrap()
}

fn owed(x: &ServicingLoanInput) -> i64 {
    report(x)["summary"]["payoffQuoteCents"].as_i64().unwrap()
}

fn state(x: &ServicingLoanInput) -> (i64, i64, i64, bool) {
    let r = report(x);
    let (s, h) = (&r["summary"], &r["highlights"]);
    (
        s["payoffQuoteCents"].as_i64().unwrap(),
        s["unallocatedOverpaymentCents"].as_i64().unwrap_or(0),
        h["daysPastDue"].as_i64().unwrap_or(0),
        h["isPaidInFull"].as_bool().unwrap_or(false),
    )
}

const CLOSED: (i64, i64, i64, bool) = (0, 0, 0, true);

fn four_on_time() -> Vec<Value> {
    ["2026-02-01", "2026-03-01", "2026-04-01", "2026-05-01"]
        .iter()
        .map(|d| pay(d, d, BILL))
        .collect()
}

fn quote(model: &str) -> i64 {
    owed(&input(model, "2026-05-15", four_on_time(), json!({})))
}

fn simple(
    model: &str,
    snapshot: &str,
    over: i64,
    on_payoff: i64,
    on_autopay: i64,
    alone: i64,
) -> ServicingLoanInput {
    let mut deposits = four_on_time();
    deposits.push(with_refund(
        pay("payoff", "2026-05-15", quote(model) + over),
        "2026-06-20",
        on_payoff,
    ));
    deposits.push(with_refund(
        pay("autopay", "2026-06-01", BILL),
        "2026-06-20",
        on_autopay,
    ));
    if alone > 0 {
        let mut d = pay("sent back", "2026-06-20", alone);
        d["isAdhocRefund"] = json!(true);
        deposits.push(d);
    }
    input(model, snapshot, deposits, json!({}))
}

#[test]
fn part_a_extra_payment_goes_back_recorded_on_payoff_and_loan_stays_paid_off() {
    for model in MODELS {
        for day in ["2026-06-20", "2026-07-15"] {
            assert_eq!(state(&simple(model, day, 0, BILL, 0, 0)), CLOSED, "{model}, {day}");
        }
    }
}

#[test]
fn part_a_makes_no_difference_which_payment_refund_is_recorded_on() {
    for model in MODELS {
        let autopay = state(&simple(model, "2026-07-15", 0, 0, BILL, 0));
        assert_eq!(
            state(&simple(model, "2026-07-15", 0, BILL, 0, 0)),
            autopay,
            "{model}: on payoff or on extra payment"
        );
        assert_eq!(
            state(&simple(model, "2026-07-15", 0, 0, 0, BILL)),
            autopay,
            "{model}: on its own or on extra payment"
        );
    }
}

#[test]
fn part_a_payoff_overpaid_by_200_and_one_refund_covers_both() {
    for model in MODELS {
        let x = simple(model, "2026-07-15", 20_000, BILL + 20_000, 0, 0);
        assert_eq!(state(&x), CLOSED, "{model}");
        let r = report(&x);
        let payoff_trace = r["depositTraces"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["depositId"] == "payoff")
            .unwrap();
        assert_eq!(payoff_trace["refunds"].as_array().unwrap().len(), 1, "{model}: no duplicate refund record");
    }
}

#[test]
fn part_a_refund_exceeds_held_only_difference_is_owed() {
    for model in MODELS {
        let (owed, held, _, _) = state(&simple(model, "2026-06-20", 0, 100_000, 0, 0));
        assert_eq!((owed, held), (100_000 - BILL, 0), "{model}");
    }
}

#[test]
fn part_a_everyday_refinance_loan() {
    let terms = json!({
        "startDate": "2025-09-08",
        "principalCents": 1_850_000,
        "annualRateBps": 1375,
        "annualRatePct": 13.75,
        "termMonths": 48,
        "convention": "ACTUAL_365"
    });
    let mut deposits: Vec<Value> = [
        "2025-10-08", "2025-11-08", "2025-12-08", "2026-01-08",
        "2026-02-08", "2026-03-08", "2026-04-08", "2026-05-08",
    ]
    .iter()
    .map(|d| pay(d, d, 50_288))
    .collect();
    let model = "DAILY_SIMPLE_INTEREST";
    let q = owed(&input(model, "2026-05-20", deposits.clone(), terms.clone()));
    deposits.push(with_refund(
        pay("refinance", "2026-05-20", 1_630_000),
        "2026-06-24",
        1_630_000 - q + 50_288,
    ));
    deposits.push(pay("autopay", "2026-06-08", 50_288));
    let x = input(model, "2026-08-31", deposits, terms);
    assert_eq!(state(&x), CLOSED);
    assert_eq!(certify_servicing_loan(&x).unwrap().status, "CERTIFIED");
}

#[test]
fn part_b_payoff_and_small_refund_matches_paid_ahead_rule() {
    let terms = json!({
        "principalCents": 2_220_000,
        "annualRateBps": 800,
        "annualRatePct": 8.0,
        "termMonths": 24
    });
    for model in MODELS {
        let each = report(&input(model, "2026-01-01", vec![], terms.clone()))["bills"][0]["totalDueCents"]
            .as_i64()
            .unwrap();
        let two = vec![pay("feb", "2026-02-01", each), pay("mar", "2026-03-01", each)];
        let q = owed(&input(model, "2026-03-21", two.clone(), terms.clone()));
        let days_late = |last: Value| {
            state(&input(model, "2026-05-11", [two.clone(), vec![last]].concat(), terms.clone())).2
        };
        assert_eq!(days_late(pay("less", "2026-03-21", q - 49_078)), 0, "{model}: sends less");
        assert_eq!(
            days_late(with_refund(pay("payoff", "2026-03-21", q), "2026-03-25", 49_078)),
            0,
            "{model}: gets $490.78 back"
        );
    }
}

#[test]
fn part_b_convert_excess_to_principal_does_not_treat_kept_excess_as_paid_ahead() {
    let terms = json!({
        "principalCents": 2_220_000,
        "annualRateBps": 800,
        "annualRatePct": 8.0,
        "termMonths": 24,
        "convertExcessToPrincipal": true
    });
    for model in MODELS {
        let each = report(&input(model, "2026-01-01", vec![], terms.clone()))["bills"][0]["totalDueCents"]
            .as_i64()
            .unwrap();
        let two = vec![pay("feb", "2026-02-01", each), pay("mar", "2026-03-01", each)];
        let q = owed(&input(model, "2026-03-21", two.clone(), terms.clone()));
        let x = input(
            model,
            "2026-05-11",
            [two, vec![with_refund(pay("payoff", "2026-03-21", q), "2026-03-25", 49_078)]].concat(),
            terms.clone(),
        );
        let (owed_now, _, dpd, is_paid) = state(&x);
        assert!(!is_paid && owed_now > 0, "{model}: loan reopened");
        assert!(dpd > 0, "{model}: with convertExcessToPrincipal=true, next bill after refund stays open");
        let cert = certify_servicing_loan(&x).unwrap();
        assert_eq!(cert.status, "CERTIFIED", "{model}: {:?}", cert.invariants);
    }
}

#[test]
fn part_c_refund_earns_exact_day_count_interest_from_refund_date_in_every_model() {
    for model in MODELS {
        let mut deposits = four_on_time();
        deposits.push(with_refund(
            pay("payoff", "2026-05-15", quote(model)),
            "2026-06-20",
            70_000,
        ));
        assert_eq!(owed(&input(model, "2026-07-01", deposits, json!({}))), 70_257, "{model}");
    }
}

#[test]
fn part_d_every_bill_still_adds_up() {
    let terms = json!({
        "startDate": "2025-01-01",
        "principalCents": 350_000,
        "annualRateBps": 1100,
        "annualRatePct": 11.0,
        "termMonths": 4,
        "convention": "ACTUAL_365",
        "contractPaymentCents": 141_389
    });
    for model in MODELS {
        let mut deposits = vec![pay("feb", "2025-02-04", 97_558), pay("mar", "2025-03-11", 206_428)];
        let q = owed(&input(model, "2025-04-16", deposits.clone(), terms.clone()));
        deposits.push(with_refund(pay("payoff", "2025-04-16", q), "2025-04-18", 338));
        let x = input(model, "2025-06-10", deposits, terms.clone());
        for b in report(&x)["bills"].as_array().unwrap() {
            let c = |field: &str| b[field].as_i64().unwrap();
            assert_eq!(
                c("totalDueCents") - c("totalPaidCents"),
                c("remainingDueCents"),
                "{model}, bill {}: due - paid = left to pay",
                b["billNo"]
            );
        }
        let cert = certify_servicing_loan(&x).unwrap();
        assert_eq!(cert.status, "CERTIFIED", "{model}: {:?}", cert.invariants);
        assert_eq!(cert.invariants.len(), 7);
    }
}

#[test]
fn keep_until_refund_date_loan_is_paid_off_and_holds_extra() {
    for model in MODELS {
        assert_eq!(state(&simple(model, "2026-06-19", 0, BILL, 0, 0)), (0, BILL, 0, true), "{model}");
    }
}

#[test]
fn keep_refund_of_payoff_reopens_loan_on_refund_date() {
    for model in MODELS {
        let mut deposits = four_on_time();
        deposits.push(with_refund(
            pay("payoff", "2026-05-15", quote(model)),
            "2026-06-20",
            70_000,
        ));
        let (owed, held, _, _) = state(&input(model, "2026-06-20", deposits, json!({})));
        assert_eq!((owed, held), (70_000, 0), "{model}");
    }
}

#[test]
fn keep_certificate_passes_on_all_part_a_shapes() {
    for model in MODELS {
        for (on_payoff, on_autopay, alone) in [(BILL, 0, 0), (0, BILL, 0), (0, 0, BILL), (100_000, 0, 0)] {
            let c = certify_servicing_loan(&simple(model, "2026-07-15", 0, on_payoff, on_autopay, alone)).unwrap();
            assert_eq!(c.status, "CERTIFIED", "{model}: {:?}", c.invariants);
            assert_eq!(c.invariants.len(), 7);
        }
    }
}

#[derive(Clone)]
struct Rng(u64);
impl Rng {
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn range(&mut self, lo: i64, hi: i64) -> i64 {
        lo + (self.next_u64() % ((hi - lo + 1) as u64)) as i64
    }
}

fn add_days_iso(iso: &str, days: i64) -> String {
    let parts: Vec<i32> = iso.split('-').map(|p| p.parse().unwrap()).collect();
    let (mut y, mut m, mut d) = (parts[0], parts[1], parts[2]);
    let is_leap = |yr: i32| (yr % 4 == 0 && yr % 100 != 0) || yr % 400 == 0;
    let dim = |yr: i32, mo: i32| match mo {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => if is_leap(yr) { 29 } else { 28 },
        _ => unreachable!(),
    };
    let mut rem = days;
    while rem > 0 {
        d += 1;
        if d > dim(y, m) {
            d = 1;
            m += 1;
            if m > 12 {
                m = 1;
                y += 1;
            }
        }
        rem -= 1;
    }
    format!("{y:04}-{m:02}-{d:02}")
}

#[test]
fn randomized_post_payoff_refund_sweep_passes_certification_and_conservation() {
    let mut rng = Rng(0x153_2026_1224);
    let convs = ["THIRTY_360", "ACTUAL_365", "ACTUAL_360", "ACTUAL_ACTUAL"];
    let partial_modes = ["WHOLE", "BY_DAYS"];
    let mut failures: Vec<String> = Vec::new();
    let total_loans = 1200;

    for idx in 0..total_loans {
        let model = MODELS[idx % 3];
        let conv = convs[rng.range(0, 3) as usize];
        let pm_mode = partial_modes[rng.range(0, 1) as usize];
        let conv_excess = rng.range(0, 1) == 1;
        let prin = rng.range(200_000, 3_000_000);
        let rate_bps = rng.range(300, 2400);
        let term = rng.range(4, 24);
        let higher_cp = rng.range(0, 2) == 0;
        let start = if rng.range(0, 1) == 0 { "2025-01-01" } else { "2026-01-05" };

        let mut base_terms = json!({
            "startDate": start,
            "principalCents": prin,
            "annualRateBps": rate_bps,
            "annualRatePct": (rate_bps as f64) / 100.0,
            "termMonths": term,
            "convention": conv,
            "partialMonths": if model == "MONTHLY_ON_BALANCE" { pm_mode } else { "WHOLE" },
            "convertExcessToPrincipal": conv_excess,
        });
        let sched_pmt = report(&input(model, start, vec![], base_terms.clone()))["bills"][0]["totalDueCents"]
            .as_i64()
            .unwrap();
        if higher_cp {
            let bump = rng.range(10_000, 60_000);
            base_terms["contractPaymentCents"] = json!(sched_pmt + bump);
        }

        let paid_bills = rng.range(0, (term - 2).min(4));
        let mut deposits = Vec::new();
        for bi in 0..paid_bills {
            let d = add_days_iso(start, (bi + 1) * 30 + rng.range(0, 8));
            let amt = (sched_pmt + rng.range(-5_000, 5_000)).max(1_000);
            deposits.push(pay(&format!("P{bi}"), &d, amt));
        }
        let payoff_day = add_days_iso(start, (paid_bills + 1) * 30 + rng.range(5, 22));
        let q = owed(&input(model, &payoff_day, deposits.clone(), base_terms.clone()));
        if q <= 5_000 {
            continue;
        }
        let over = if rng.range(0, 2) == 0 { rng.range(1_000, 30_000) } else { 0 };
        let extra_ap = if rng.range(0, 2) == 0 { rng.range(5_000, sched_pmt) } else { 0 };
        let ref_day = add_days_iso(&payoff_day, rng.range(1, 55));
        let snap_day = add_days_iso(&ref_day, rng.range(0, 60));
        let refund_amt = rng.range(100, (q + over + extra_ap).min(150_000));

        let mut deps_rf = deposits.clone();
        deps_rf.push(with_refund(pay("payoff", &payoff_day, q + over), &ref_day, refund_amt));
        if extra_ap > 0 {
            let ap_day = add_days_iso(&payoff_day, rng.range(1, 15).min((ref_day.as_bytes()[0] as i64) + 10));
            if ap_day <= ref_day {
                deps_rf.push(pay("autopay", &ap_day, extra_ap));
            }
        }
        let x = input(model, &snap_day, deps_rf, base_terms.clone());
        let Ok(cert) = certify_servicing_loan(&x) else {
            failures.push(format!("loan {idx} ({model}, {conv}, pm={pm_mode}, higher_cp={higher_cp}, exc={conv_excess}): evaluate/certify err"));
            continue;
        };
        if cert.status != "CERTIFIED" {
            let bad: Vec<_> = cert.invariants.iter().filter(|i| !i.passed).map(|i| format!("{}: {}", i.id, i.detail)).collect();
            failures.push(format!("loan {idx} ({model}, {conv}, pm={pm_mode}, higher_cp={higher_cp}, exc={conv_excess}): {:?} | input={}", bad, serde_json::to_string(&x).unwrap()));
            continue;
        }
        let r = report(&x);
        let po = r["summary"]["payoffQuoteCents"].as_i64().unwrap();
        let held = r["summary"]["unallocatedOverpaymentCents"].as_i64().unwrap();
        let is_paid = r["highlights"]["isPaidInFull"].as_bool().unwrap();
        if po > 0 && held > 0 {
            failures.push(format!("loan {idx} ({model}): payoff={po} AND held={held}"));
        }
        if !is_paid {
            for b in r["bills"].as_array().unwrap() {
                let due = b["totalDueCents"].as_i64().unwrap();
                let paid = b["totalPaidCents"].as_i64().unwrap();
                let rem = b["remainingDueCents"].as_i64().unwrap();
                if due - paid != rem {
                    failures.push(format!("loan {idx} ({model}): bill {} due={due} paid={paid} rem={rem}", b["billNo"]));
                }
            }
        }
        if !conv_excess && extra_ap == 0 && over == 0 && refund_amt < q / 4 {
            let x_less = input(
                model,
                &snap_day,
                [deposits, vec![pay("less", &payoff_day, q - refund_amt)]].concat(),
                base_terms,
            );
            let r_less = report(&x_less);
            if r_less["highlights"]["hasOpenBills"].as_bool() == Some(true) {
                let dpd_less = r_less["highlights"]["daysPastDue"].as_i64().unwrap_or(0);
                let dpd_rf = r["highlights"]["daysPastDue"].as_i64().unwrap_or(0);
                if dpd_rf > dpd_less {
                    failures.push(format!("loan {idx} ({model}): dpd_rf={dpd_rf} > dpd_less={dpd_less}"));
                }
            }
        }
    }

    assert!(
        failures.is_empty(),
        "{} / {total_loans} randomized post-payoff refund failures:\n{}",
        failures.len(),
        failures.iter().take(10).cloned().collect::<Vec<_>>().join("\n")
    );
}

#[test]
fn tamper_killer_rejects_held_overpayment_while_loan_reopened_by_refund() {
    for model in MODELS {
        let mut deposits = four_on_time();
        deposits.push(with_refund(
            pay("payoff", "2026-05-15", quote(model)),
            "2026-06-20",
            70_000,
        ));
        let x = input(model, "2026-07-01", deposits, json!({}));
        let mut tampered = evaluate_servicing_loan(&x).unwrap();
        if let Some(t) = tampered.deposit_traces.iter_mut().find(|t| t.deposit_id == "payoff") {
            t.unallocated_excess_cents = 1_000;
            t.net_applied_cents -= 1_000;
            t.allocated_principal_cents -= 1_000;
        }
        tampered.summary.unallocated_overpayment_cents = 1_000;
        tampered.highlights.overpayment_cents = 1_000;
        tampered.highlights.has_overpayment = true;
        let cert = verify_servicing_report_invariants(&x, &tampered).unwrap();
        assert_eq!(cert.status, "INVARIANT_FAILED", "{model}: tamper must fail");
    }
}
