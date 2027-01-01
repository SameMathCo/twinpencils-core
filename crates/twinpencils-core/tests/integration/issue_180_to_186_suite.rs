//! Comprehensive regression, sibling-model, and adversarial suite for Issues #180–#186.

use serde_json::{json, Value};
use twinpencils_core::formal_proofs::certify_servicing_loan;
use twinpencils_core::servicing::{evaluate_servicing_loan, ServicingEvaluationReport, ServicingLoanInput};

const DAILY: &str = "DAILY_SIMPLE_INTEREST";
const MONTHLY: &str = "MONTHLY_ON_BALANCE";
const AMORTIZED: &str = "AMORTIZED";
const MODELS: [&str; 3] = [DAILY, MONTHLY, AMORTIZED];

struct Lcg(u32);
impl Lcg {
    fn next_u32(&mut self) -> u32 {
        self.0 = self.0.wrapping_mul(1_103_515_245).wrapping_add(12_345);
        self.0 >> 8
    }
    fn gen(&mut self, n: u32) -> u32 {
        self.next_u32() % n
    }
}

fn days_in_month(y: i32, m: u32) -> u32 {
    match m {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 => {
            if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 {
                29
            } else {
                28
            }
        }
        _ => 30,
    }
}

fn parse_ymd(s: &str) -> (i32, u32, u32) {
    (
        s[0..4].parse().unwrap(),
        s[5..7].parse().unwrap(),
        s[8..10].parse().unwrap(),
    )
}

fn fmt_ymd(y: i32, m: u32, d: u32) -> String {
    format!("{:04}-{:02}-{:02}", y, m, d)
}

fn add_days(iso: &str, delta: i32) -> String {
    let (mut y, mut m, mut d) = parse_ymd(iso);
    let mut n = delta;
    while n > 0 {
        let dim = days_in_month(y, m);
        if d < dim {
            d += 1;
        } else {
            d = 1;
            if m == 12 {
                m = 1;
                y += 1;
            } else {
                m += 1;
            }
        }
        n -= 1;
    }
    while n < 0 {
        if d > 1 {
            d -= 1;
        } else {
            if m == 1 {
                m = 12;
                y -= 1;
            } else {
                m -= 1;
            }
            d = days_in_month(y, m);
        }
        n += 1;
    }
    fmt_ymd(y, m, d)
}

fn days_from(a: &str, b: &str) -> i64 {
    let to_ord = |s: &str| -> i64 {
        let (mut y, m, d) = parse_ymd(s);
        let mut mm = m as i64;
        if mm <= 2 {
            y -= 1;
            mm += 12;
        }
        let yy = y as i64;
        365 * yy + yy / 4 - yy / 100 + yy / 400 + (153 * (mm - 3) + 2) / 5 + d as i64
    };
    to_ord(b) - to_ord(a)
}

fn loan_json(model: &str, snapshot: &str, deposits: Vec<Value>, more: Value) -> ServicingLoanInput {
    let mut v = json!({
        "id": "L",
        "name": "L",
        "startDate": "2026-01-01",
        "snapshotDate": snapshot,
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "contractPaymentCents": 88_849,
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

fn eval_cert(input: &ServicingLoanInput) -> ServicingEvaluationReport {
    let rep = evaluate_servicing_loan(input).expect("eval ok");
    let cert = certify_servicing_loan(input).expect("cert ok");
    assert_eq!(
        cert.status,
        "CERTIFIED",
        "cert failed for {} ({:?}, snap={}): {:?}",
        input.id,
        input.billing_model,
        input.snapshot_date,
        cert.invariants.iter().filter(|i| !i.passed).collect::<Vec<_>>()
    );
    assert_eq!(cert.invariants.len(), 7);
    rep
}

fn pay_with_refund(id: &str, eff: &str, amt: i64, ref_eff: &str, ref_amt: i64) -> Value {
    json!({
        "id": id,
        "effectiveDate": eff,
        "amountCents": amt,
        "refunds": [{"id": "R", "effectiveDate": ref_eff, "amountCents": ref_amt}],
    })
}

fn pay(id: &str, eff: &str, amt: i64) -> Value {
    json!({"id": id, "effectiveDate": eff, "amountCents": amt})
}

// =========================================================================
// Issue #180: Late bill stays late after a refund (all 3 models + threshold + ALL_DUE_BILLS)
// =========================================================================

#[test]
fn issue_180_late_bill_keeps_original_due_date_after_partial_and_full_refund() {
    for model in MODELS {
        let deps = vec![pay_with_refund("p", "2026-04-10", 100_000, "2026-04-20", 10_000)];
        let r19 = eval_cert(&loan_json(model, "2026-04-19", vec![pay("p", "2026-04-10", 100_000)], json!({})));
        assert_eq!(r19.highlights.days_past_due, 49, "{model}");

        let r20 = eval_cert(&loan_json(model, "2026-04-20", deps.clone(), json!({})));
        assert_eq!(r20.highlights.days_past_due, 50, "{model} on refund day");
        assert_eq!(r20.summary.total_past_due_cents, 176_547, "{model} past due on refund day");

        let r30 = eval_cert(&loan_json(model, "2026-04-30", deps.clone(), json!({})));
        assert_eq!(r30.highlights.days_past_due, 60, "{model} 10d after refund");
        assert_eq!(r30.summary.total_past_due_cents, 3 * 88_849 - 90_000, "{model}");

        // Partial on Feb ($500 paid, $100 back) -> still late from Feb 1 (78 / 88 DPD)
        let d_feb = vec![pay_with_refund("p", "2026-04-10", 50_000, "2026-04-20", 10_000)];
        assert_eq!(eval_cert(&loan_json(model, "2026-04-20", d_feb.clone(), json!({}))).highlights.days_past_due, 78, "{model}");
        assert_eq!(eval_cert(&loan_json(model, "2026-04-30", d_feb, json!({}))).highlights.days_past_due, 88, "{model}");

        // Full refund ($1,000 paid, $1,000 back): Feb reopens on Apr 20 (10d), March was never paid in full (60d)
        let d_full = vec![pay_with_refund("p", "2026-04-10", 100_000, "2026-04-20", 100_000)];
        assert_eq!(eval_cert(&loan_json(model, "2026-04-30", d_full, json!({}))).highlights.days_past_due, 60, "{model}");

        // Paid-in-full bill reopened by refund starts fresh from refund day (10d)
        let d_reopen = vec![pay_with_refund("p", "2026-04-10", 3 * 88_849, "2026-04-20", 88_849)];
        assert_eq!(eval_cert(&loan_json(model, "2026-04-30", d_reopen, json!({}))).highlights.days_past_due, 10, "{model}");

        // Handoff keeps 60 DPD on Apr 30
        let r25 = eval_cert(&loan_json(model, "2026-04-25", deps, json!({})));
        let snap = serde_json::to_value(r25.closing_snapshot).unwrap();
        let next = loan_json(
            model,
            "2026-04-30",
            vec![],
            json!({
                "startDate": "2026-04-25",
                "principalCents": snap["principalCents"],
                "termMonths": snap["paymentsLeft"],
                "contractPaymentCents": snap["regularPaymentCents"],
                "opening": snap,
            }),
        );
        assert_eq!(eval_cert(&next).highlights.days_past_due, 60, "{model} handoff");
    }

    // Delinquency threshold: bill with $10 open and $25 threshold was NOT late before refund -> starts fresh from refund day
    for model in MODELS {
        let deps = vec![
            pay("f", "2026-02-01", 88_849),
            pay_with_refund("p", "2026-03-10", 87_849, "2026-03-20", 5_000),
        ];
        let rep = eval_cert(&loan_json(model, "2026-03-30", deps, json!({"delinquencyThresholdCents": 2_500})));
        assert_eq!(rep.highlights.days_past_due, 10, "{model} threshold bill restarts on refund day");
    }

    // AMORTIZED ALL_DUE_BILLS matches PER_BILL, including with fee-last (!feesCountTowardDelinquency)
    for scope in ["ALL_DUE_BILLS", "PER_BILL"] {
        let got: Vec<i64> = [(90_000, 10_000), (100_000, 10_000), (200_000, 100_000)]
            .into_iter()
            .map(|(p, b)| {
                eval_cert(&loan_json(
                    AMORTIZED,
                    "2026-04-30",
                    vec![pay_with_refund("p", "2026-04-10", p, "2026-04-20", b)],
                    json!({"waterfallScope": scope}),
                ))
                .highlights
                .days_past_due
            })
            .collect();
        assert_eq!(got, vec![60, 60, 29], "{scope}");
    }

    // ALL_DUE_BILLS + per-term fee excluded from delinquency must not let fee cash disguise a late bill
    let fee_rep = eval_cert(&loan_json(
        AMORTIZED,
        "2026-04-30",
        vec![pay_with_refund("p", "2026-04-10", 100_000, "2026-04-20", 10_000)],
        json!({
            "waterfallScope": "ALL_DUE_BILLS",
            "perTermFees": [{"period": 2, "feeCents": 1_500, "label": "Fee"}],
        }),
    ));
    assert_eq!(fee_rep.highlights.days_past_due, 60);
}

#[test]
fn issue_180_200_loan_sweep_per_model() {
    let mut rng = Lcg(20261224);
    for model in MODELS {
        for _ in 0..200 {
            let start = format!("2026-{:02}-{:02}", 1 + rng.gen(6), 1 + rng.gen(9));
            let principal = (20 + rng.gen(380)) as i64 * 10_000;
            let rate = (500 + rng.gen(2800)) as f64 / 100.0;
            let term = [24u32, 36, 60][rng.gen(3) as usize];
            let base = json!({
                "startDate": start,
                "principalCents": principal,
                "annualRatePct": rate,
                "termMonths": term,
                "contractPaymentCents": Value::Null,
            });
            let init_in = loan_json(model, &start, vec![], base.clone());
            let bills = evaluate_servicing_loan(&init_in).unwrap().bills;
            let pmt = bills[0].total_due_cents;
            let behind = 1 + rng.gen(3) as usize;
            let paid_on = add_days(&bills[behind - 1].due_date, 1 + rng.gen(20) as i32);
            let amt = ((pmt as f64) * (20 + rng.gen(80 * behind as u32)) as f64 / 100.0).round() as i64;
            let back_on = add_days(&paid_on, 1 + rng.gen(8) as i32);
            let back = (((amt as f64) * (5 + rng.gen(95)) as f64 / 100.0).round() as i64).max(1);
            let snap = add_days(&back_on, rng.gen(25) as i32);

            let never = (amt / pmt) as usize;
            let kept = ((amt - back) / pmt) as usize;
            let right = days_from(&bills[never].due_date, &snap)
                .max(if kept < never { days_from(&back_on, &snap) } else { 0 })
                .max(0);
            let got = eval_cert(&loan_json(
                model,
                &snap,
                vec![pay_with_refund("p", &paid_on, amt, &back_on, back)],
                base,
            ))
            .highlights
            .days_past_due;
            assert_eq!(got, right, "{model} start={start} amt={amt} back={back} snap={snap}");
        }
    }
}

// =========================================================================
// Issue #181: AMORTIZED ALL_DUE_BILLS pays forward instead of holding money
// =========================================================================

#[test]
fn issue_181_all_due_bills_pays_ahead_and_preserves_issue_172_credit() {
    let opts = json!({"waterfallScope": "ALL_DUE_BILLS"});
    // Two bills paid at once on Feb 1 -> March is paid, 0 past due, 0 held
    let r = eval_cert(&loan_json(AMORTIZED, "2026-03-20", vec![pay("p1", "2026-02-01", 177_698)], opts.clone()));
    assert_eq!(r.summary.total_past_due_cents, 0);
    assert_eq!(r.highlights.days_past_due, 0);
    assert_eq!(r.summary.unallocated_overpayment_cents, 0);
    assert_eq!(r.summary.payoff_quote_cents, 846_844);

    // $900 every month x5 -> July asks 88849 - 5*1151 = 83094, 0 held
    let deps_900: Vec<Value> = ["02", "03", "04", "05", "06"]
        .iter()
        .enumerate()
        .map(|(i, m)| pay(&format!("p{i}"), &format!("2026-{m}-01"), 90_000))
        .collect();
    let r900 = eval_cert(&loan_json(AMORTIZED, "2026-06-01", deps_900, opts.clone()));
    let next = r900.bills.iter().find(|b| b.remaining_due_cents > 0).unwrap();
    assert_eq!(next.due_date, "2026-07-01");
    assert_eq!(next.remaining_due_cents, 88_849 - 5 * 1_151);
    assert_eq!(r900.summary.unallocated_overpayment_cents, 0);

    // ON_DUE_DATE + ALL_DUE_BILLS
    let r_odd = eval_cert(&loan_json(
        AMORTIZED,
        "2026-03-20",
        vec![pay("p1", "2026-02-01", 177_698)],
        json!({"waterfallScope": "ALL_DUE_BILLS", "earlyInstallments": "ON_DUE_DATE"}),
    ));
    assert_eq!(r_odd.summary.total_past_due_cents, 0);
    assert_eq!(r_odd.highlights.days_past_due, 0);

    // Refund + ALL_DUE_BILLS matches kept money and passes certificate
    let r_rf = eval_cert(&loan_json(
        AMORTIZED,
        "2026-03-25",
        vec![pay_with_refund("p1", "2026-03-10", 200_000, "2026-03-20", 10_000)],
        opts.clone(),
    ));
    let r_kept = eval_cert(&loan_json(AMORTIZED, "2026-03-25", vec![pay("p1", "2026-03-10", 190_000)], opts.clone()));
    assert_eq!(r_rf.summary.payoff_quote_cents, r_kept.summary.payoff_quote_cents);

    // convertExcessToPrincipal still puts extra onto principal
    let r_exc = eval_cert(&loan_json(
        AMORTIZED,
        "2026-02-01",
        vec![pay("p1", "2026-02-01", 177_698)],
        json!({"waterfallScope": "ALL_DUE_BILLS", "convertExcessToPrincipal": true}),
    ));
    assert_eq!(r_exc.bills.iter().find(|b| b.remaining_due_cents > 0).unwrap().due_date, "2026-03-01");
    assert_eq!(r_exc.summary.unallocated_overpayment_cents, 0);

    // INTEREST-only payment spilling onto later bills must not reduce Feb/Mar past due
    let r_int = eval_cert(&loan_json(
        AMORTIZED,
        "2026-03-20",
        vec![json!({"id": "i1", "effectiveDate": "2026-03-10", "amountCents": 50_000, "applyTo": ["INTEREST"]})],
        opts.clone(),
    ));
    assert_eq!(
        r_int.summary.total_past_due_cents,
        2 * 88_849 - r_int.bills[0].scheduled_interest_cents - r_int.bills[1].scheduled_interest_cents
    );

    // #172 preservation under ALL_DUE_BILLS: paying $1 after -$150 credit lowers payoff by $1
    let paid = vec![pay("feb", "2026-02-01", 88_849), pay("mar", "2026-03-01", 88_849)];
    let mut paid_1 = paid.clone();
    paid_1.push(pay("d", "2026-03-15", 100));
    let cr_opts = json!({
        "waterfallScope": "ALL_DUE_BILLS",
        "interestAdjustments": [{"id": "A", "effectiveDate": "2026-03-10", "amountCents": -15_000}],
    });
    let po_wo = eval_cert(&loan_json(AMORTIZED, "2026-03-15", paid, cr_opts.clone())).summary.payoff_quote_cents;
    let po_wi = eval_cert(&loan_json(AMORTIZED, "2026-03-15", paid_1, cr_opts)).summary.payoff_quote_cents;
    assert_eq!(po_wo - po_wi, 100, "#172 must hold under ALL_DUE_BILLS");
}

// =========================================================================
// Issue #182: AMORTIZED added interest + extra money + fee-credit ordering + post-due refund
// =========================================================================

#[test]
fn issue_182_added_interest_extra_money_fee_order_and_post_due_refund() {
    let added = |more: Value| -> Value {
        let mut v = json!({
            "interestAdjustments": [{"id": "I", "effectiveDate": "2026-02-10", "amountCents": 5_000, "reason": "correction"}],
        });
        if let Some(obj) = more.as_object() {
            for (k, val) in obj {
                v[k] = val.clone();
            }
        }
        v
    };
    let check_same = |deps: Vec<Value>, snap: &str, extra_opts: Value| {
        let a = eval_cert(&loan_json(AMORTIZED, snap, deps.clone(), added(extra_opts.clone())));
        let b = eval_cert(&loan_json(AMORTIZED, snap, deps, extra_opts));
        let open_a: Vec<(String, i64)> = a.bills.iter().filter(|x| x.remaining_due_cents > 0).map(|x| (x.due_date.clone(), x.remaining_due_cents)).collect();
        let mut open_b: Vec<(String, i64)> = b.bills.iter().filter(|x| x.remaining_due_cents > 0).map(|x| (x.due_date.clone(), x.remaining_due_cents)).collect();
        if let Some(last) = open_b.last_mut() {
            last.1 += 5_000;
        }
        assert_eq!(open_a, open_b, "snap={snap}");
        assert_eq!(a.summary.total_past_due_cents, b.summary.total_past_due_cents, "past due snap={snap}");
        assert_eq!(a.highlights.days_past_due, b.highlights.days_past_due, "dpd snap={snap}");
    };
    let feb = pay("F", "2026-02-01", 88_849);
    for extra in [3_000, 5_000, 8_000] {
        check_same(vec![feb.clone(), pay("M", "2026-03-01", 88_849 + extra)], "2026-03-01", json!({}));
        check_same(vec![feb.clone(), pay("M", "2026-03-01", 88_849 + extra)], "2026-04-20", json!({}));
    }
    check_same(vec![feb.clone(), pay("M", "2026-03-01", 3 * 88_849)], "2026-05-20", json!({}));
    check_same(vec![feb.clone(), pay("M", "2026-03-01", 91_849)], "2026-04-20", json!({"earlyInstallments": "ON_DUE_DATE"}));
    check_same(vec![feb.clone(), pay_with_refund("M", "2026-03-01", 96_849, "2026-03-10", 8_000)], "2026-04-20", json!({}));
    check_same(vec![feb.clone(), pay_with_refund("M", "2026-03-01", 96_849, "2026-03-10", 3_000)], "2026-04-20", json!({}));
    // Post-due-date refund (April 5 > April 1) where April only received added-interest bill-gap credit
    check_same(vec![feb.clone(), pay_with_refund("M", "2026-03-01", 96_849, "2026-04-05", 8_000)], "2026-04-20", json!({}));
    check_same(vec![feb.clone(), pay_with_refund("M", "2026-03-01", 96_849, "2026-04-05", 3_000)], "2026-04-20", json!({}));
    // Combined with ALL_DUE_BILLS (#181 + #182)
    check_same(vec![feb.clone(), pay_with_refund("M", "2026-03-01", 96_849, "2026-03-10", 3_000)], "2026-04-20", json!({"waterfallScope": "ALL_DUE_BILLS"}));

    // Combined late fee + added interest: fee credit MUST apply first (not starved by added-interest credit)
    let combo = eval_cert(&loan_json(
        AMORTIZED,
        "2026-03-01",
        vec![feb.clone(), pay("M", "2026-03-01", 91_849)],
        added(json!({"fees": [{"id": "LF", "effectiveDate": "2026-02-17", "amountCents": 1_500, "kind": "LATE"}]})),
    ));
    let mar = combo.bills.iter().find(|b| b.due_date == "2026-03-01").unwrap();
    let apr = combo.bills.iter().find(|b| b.due_date == "2026-04-01").unwrap();
    assert_eq!(apr.remaining_due_cents, 85_849, "both $15 fee + $15 extra should lower April to $858.49");
    assert_eq!(mar.late_fee_credit_cents, 1_500, "late fee credit must not be starved by added-interest credit");

    // Upcoming bill with both late fee + added interest: fee credit applies first to April, extra lowers May
    let combo_upcoming = eval_cert(&loan_json(
        AMORTIZED,
        "2026-03-15",
        vec![feb.clone(), pay("M", "2026-03-01", 88_849), pay("A", "2026-03-15", 91_849)],
        json!({
            "interestAdjustments": [{"id": "I", "effectiveDate": "2026-03-10", "amountCents": 5_000}],
            "fees": [{"id": "LF", "effectiveDate": "2026-03-10", "amountCents": 1_500, "kind": "LATE"}],
        }),
    ));
    let apr_u = combo_upcoming.bills.iter().find(|b| b.due_date == "2026-04-01").unwrap();
    let may_u = combo_upcoming.bills.iter().find(|b| b.due_date == "2026-05-01").unwrap();
    assert_eq!(apr_u.late_fee_credit_cents, 1_500, "upcoming April bill gets $15 late fee credit first");
    assert_eq!(apr_u.remaining_due_cents, 0, "April should be paid in full");
    assert_eq!(may_u.remaining_due_cents, 88_849 - 3_000, "remaining $30 extra lowers May");
}

// =========================================================================
// Issue #183: ON_DUE_DATE refund while waiting + two waiting payments wake-up
// =========================================================================

#[test]
fn issue_183_refund_while_waiting_and_second_waiting_payment_wakes() {
    let odd = json!({"earlyInstallments": "ON_DUE_DATE"});
    let paid = [pay("F", "2026-02-01", 88_849), pay("M", "2026-03-01", 88_849)];
    for model in MODELS {
        // Full refund while waiting -> every day looks as if April never came
        let mut with_a = paid.to_vec();
        with_a.push(pay_with_refund("A", "2026-03-10", 88_849, "2026-03-20", 88_849));
        for day in ["2026-03-20", "2026-03-25", "2026-03-31", "2026-04-01", "2026-04-20", "2026-05-10"] {
            let a = eval_cert(&loan_json(model, day, with_a.clone(), odd.clone()));
            let b = eval_cert(&loan_json(model, day, paid.to_vec(), odd.clone()));
            assert_eq!(a.summary.payoff_quote_cents, b.summary.payoff_quote_cents, "{model} {day}");
            assert_eq!(a.summary.total_past_due_cents, b.summary.total_past_due_cents, "{model} {day}");
            assert_eq!(a.highlights.days_past_due, b.highlights.days_past_due, "{model} {day}");
            assert_eq!(a.summary.held_early_payments_cents, 0, "{model} {day}");
        }

        // Partial refund ($500 back) while waiting -> $388.49 keeps waiting
        let mut part = paid.to_vec();
        part.push(pay_with_refund("A", "2026-03-10", 88_849, "2026-03-20", 50_000));
        let mut kept = paid.to_vec();
        kept.push(pay("A", "2026-03-10", 38_849));
        let r25 = eval_cert(&loan_json(model, "2026-03-25", part.clone(), odd.clone()));
        assert_eq!(r25.summary.held_early_payments_cents, 38_849, "{model}");
        for day in ["2026-03-25", "2026-04-01", "2026-04-20"] {
            let a = eval_cert(&loan_json(model, day, part.clone(), odd.clone()));
            let b = eval_cert(&loan_json(model, day, kept.clone(), odd.clone()));
            assert_eq!(a.summary.payoff_quote_cents, b.summary.payoff_quote_cents, "{model} partial {day}");
            assert_eq!(a.highlights.days_past_due, b.highlights.days_past_due, "{model} partial {day}");
        }

        // Two waiting payments A & B: A pays April on Apr 1 and refunds Apr 10 -> B wakes and pays April!
        let mut two = paid.to_vec();
        two.push(pay_with_refund("A", "2026-03-10", 88_849, "2026-04-10", 88_849));
        two.push(pay("B", "2026-03-15", 88_849));
        let mut only_b = paid.to_vec();
        only_b.push(pay("B", "2026-03-15", 88_849));
        for day in ["2026-04-10", "2026-04-20"] {
            let a = eval_cert(&loan_json(model, day, two.clone(), odd.clone()));
            let b = eval_cert(&loan_json(model, day, only_b.clone(), odd.clone()));
            assert_eq!(a.summary.total_past_due_cents, 0, "{model} two-waiting {day}");
            assert_eq!(a.highlights.days_past_due, 0, "{model} two-waiting {day}");
            assert_eq!(a.summary.held_early_payments_cents, 0, "{model} two-waiting {day}");
            if model == DAILY {
                assert!((a.summary.payoff_quote_cents - b.summary.payoff_quote_cents).abs() <= 10, "{model} {day}");
            } else {
                assert_eq!(a.summary.payoff_quote_cents, b.summary.payoff_quote_cents, "{model} {day}");
            }
        }
    }

    // MOB + ACTUAL_365 two-waiting-payments: cancelled same-day split must not force BY_DAYS
    {
        let mut two = paid.to_vec();
        two.push(pay_with_refund("A", "2026-03-10", 88_849, "2026-04-10", 88_849));
        two.push(pay("B", "2026-03-15", 88_849));
        let mut only_b = paid.to_vec();
        only_b.push(pay("B", "2026-03-15", 88_849));
        let opts_a365 = json!({"earlyInstallments": "ON_DUE_DATE", "convention": "ACTUAL_365"});
        for day in ["2026-04-10", "2026-04-20", "2026-05-01"] {
            let a = eval_cert(&loan_json(MONTHLY, day, two.clone(), opts_a365.clone()));
            let b = eval_cert(&loan_json(MONTHLY, day, only_b.clone(), opts_a365.clone()));
            assert_eq!(a.summary.payoff_quote_cents, b.summary.payoff_quote_cents, "MOB ACTUAL_365 two-waiting {day}");
        }
    }

    // (a) MOB extra principal & FORGIVE after an earlier refund keep WHOLE_PERIOD semantics:
    // a later-day WHOLE_PERIOD reduction must not steal offset from an earlier refund and raise payoff.
    {
        let mut with_apr = paid.to_vec();
        with_apr.push(pay("A", "2026-04-01", 88_849));
        let mut extra_with_rf = with_apr.clone();
        extra_with_rf.push(pay_with_refund("R1", "2026-04-01", 88_849, "2026-04-10", 88_849));
        extra_with_rf.push(json!({"id": "XP", "effectiveDate": "2026-04-20", "amountCents": 20_000, "applyTo": ["PRINCIPAL"]}));
        let mut extra_ctrl = with_apr.clone();
        extra_ctrl.push(json!({"id": "XP", "effectiveDate": "2026-04-20", "amountCents": 20_000, "applyTo": ["PRINCIPAL"]}));
        let opts_u30 = json!({"convention": "THIRTY_360_US"});
        for day in ["2026-04-20", "2026-05-01", "2026-05-15"] {
            let a = eval_cert(&loan_json(MONTHLY, day, extra_with_rf.clone(), opts_u30.clone()));
            let b = eval_cert(&loan_json(MONTHLY, day, extra_ctrl.clone(), opts_u30.clone()));
            assert!(
                a.summary.payoff_quote_cents <= b.summary.payoff_quote_cents,
                "MOB extra principal after refund {day}: a={} b={}",
                a.summary.payoff_quote_cents,
                b.summary.payoff_quote_cents
            );
            assert_eq!(a.summary.total_past_due_cents, b.summary.total_past_due_cents, "MOB extra prin past due {day}");
            assert_eq!(a.highlights.days_past_due, b.highlights.days_past_due, "MOB extra prin dpd {day}");
        }

        let mut forg_with_rf = with_apr.clone();
        forg_with_rf.push(pay_with_refund("R1", "2026-04-01", 88_849, "2026-04-10", 88_849));
        let forg_opts = json!({
            "convention": "THIRTY_360_US",
            "changes": [{"id": "F", "type": "FORGIVE", "effectiveDate": "2026-04-20", "principalCents": 20_000}],
        });
        for day in ["2026-04-20", "2026-05-01", "2026-05-15"] {
            let a = eval_cert(&loan_json(MONTHLY, day, forg_with_rf.clone(), forg_opts.clone()));
            let b = eval_cert(&loan_json(MONTHLY, day, with_apr.clone(), forg_opts.clone()));
            assert!(
                a.summary.payoff_quote_cents <= b.summary.payoff_quote_cents,
                "MOB FORGIVE after refund {day}: a={} b={}",
                a.summary.payoff_quote_cents,
                b.summary.payoff_quote_cents
            );
            assert_eq!(a.summary.total_past_due_cents, b.summary.total_past_due_cents, "MOB FORGIVE past due {day}");
            assert_eq!(a.highlights.days_past_due, b.highlights.days_past_due, "MOB FORGIVE dpd {day}");
        }
    }

    // (b) AMORTIZED RATE RECALCULATE between duplicate regular payment and its refund:
    // regular installment duplicate is NOT a principal-extra reduction, so it must still
    // count before RATE RECALCULATE and leave 0 past due, 0 DPD, and 0c payoff diff.
    {
        let chg = json!({"changes": [{"id": "RC", "type": "RATE", "effectiveDate": "2026-03-07", "annualRatePct": 8.0, "payment": "RECALCULATE"}]});
        let dup = vec![
            pay("F", "2026-02-01", 88_849),
            pay("M", "2026-03-01", 88_849),
            pay_with_refund("M2", "2026-03-01", 88_849, "2026-03-13", 88_849),
        ];
        let single = vec![pay("F", "2026-02-01", 88_849), pay("M", "2026-03-01", 88_849)];
        for day in ["2026-03-20", "2026-03-31", "2026-04-01"] {
            let a = eval_cert(&loan_json(AMORTIZED, day, dup.clone(), chg.clone()));
            let b = eval_cert(&loan_json(AMORTIZED, day, single.clone(), chg.clone()));
            assert_eq!(a.summary.payoff_quote_cents, b.summary.payoff_quote_cents, "AMORT RATE dup refund payoff {day}");
            assert_eq!(a.summary.total_past_due_cents, 0, "AMORT RATE dup refund past due {day}");
            assert_eq!(a.highlights.days_past_due, 0, "AMORT RATE dup refund dpd {day}");
        }
        // After April due date without April payment, past due & DPD must still match single-payment control.
        let a_apr = eval_cert(&loan_json(AMORTIZED, "2026-04-20", dup, chg.clone()));
        let b_apr = eval_cert(&loan_json(AMORTIZED, "2026-04-20", single, chg));
        assert_eq!(a_apr.summary.payoff_quote_cents, b_apr.summary.payoff_quote_cents, "AMORT RATE dup refund 2026-04-20 payoff");
        assert_eq!(a_apr.summary.total_past_due_cents, b_apr.summary.total_past_due_cents, "AMORT RATE dup refund 2026-04-20 past due");
        assert_eq!(a_apr.highlights.days_past_due, b_apr.highlights.days_past_due, "AMORT RATE dup refund 2026-04-20 dpd");
    }

    // (c) MOB FREQUENCY (BI_WEEKLY & SEMI_MONTHLY) mid-month handoff preserves transition period frequency:
    // closingSnapshot emits currentPeriodPaymentFrequency: MONTHLY so the second piece matches one-piece exact.
    {
        for conv in ["THIRTY_360_US", "ACTUAL_365"] {
            for freq in ["BI_WEEKLY", "SEMI_MONTHLY"] {
                let hand_over = "2026-03-18";
                let seen_day = "2026-04-25";
                let deps = vec![
                    pay("F", "2026-02-01", 88_849),
                    pay("M", "2026-03-01", 88_849),
                ];
                let whole_in = loan_json(
                    MONTHLY,
                    seen_day,
                    deps.clone(),
                    json!({
                        "convention": conv,
                        "changes": [{
                            "id": "FR",
                            "type": "FREQUENCY",
                            "effectiveDate": "2026-03-10",
                            "paymentFrequency": freq,
                            "firstDueDate": "2026-04-01",
                        }],
                    }),
                );
                let hand_in = loan_json(
                    MONTHLY,
                    hand_over,
                    deps.clone(),
                    json!({
                        "convention": conv,
                        "changes": [{
                            "id": "FR",
                            "type": "FREQUENCY",
                            "effectiveDate": "2026-03-10",
                            "paymentFrequency": freq,
                            "firstDueDate": "2026-04-01",
                        }],
                    }),
                );
                let whole_rep = eval_cert(&whole_in);
                let hand_rep = eval_cert(&hand_in);
                assert_eq!(
                    hand_rep.closing_snapshot.current_period_payment_frequency.map(|f| format!("{f:?}")),
                    Some("Monthly".to_string()),
                    "MOB {conv} {freq} closingSnapshot must emit Monthly transition period frequency"
                );
                let second_in: ServicingLoanInput = serde_json::from_value(json!({
                    "id": "L",
                    "name": "L",
                    "startDate": hand_over,
                    "snapshotDate": seen_day,
                    "principalCents": 1_000_000,
                    "annualRatePct": 12.0,
                    "termMonths": 12,
                    "contractPaymentCents": hand_rep.closing_snapshot.regular_payment_cents,
                    "billingModel": MONTHLY,
                    "paymentFrequency": freq,
                    "convention": conv,
                    "roundingMode": "ROUND_HALF_UP",
                    "allocationStrategy": "FIFO",
                    "opening": hand_rep.closing_snapshot,
                    "deposits": [],
                }))
                .unwrap();
                let second_rep = eval_cert(&second_in);
                assert_eq!(second_rep.summary.payoff_quote_cents, whole_rep.summary.payoff_quote_cents, "MOB handoff {conv} {freq} payoff");
                assert_eq!(second_rep.summary.remaining_principal_cents, whole_rep.summary.remaining_principal_cents, "MOB handoff {conv} {freq} principal");
                assert_eq!(second_rep.summary.total_past_due_cents, whole_rep.summary.total_past_due_cents, "MOB handoff {conv} {freq} pastDue");
                assert_eq!(second_rep.highlights.days_past_due, whole_rep.highlights.days_past_due, "MOB handoff {conv} {freq} dpd");
                let next_bill = |r: &ServicingEvaluationReport| {
                    r.bills.iter().find(|b| b.due_date.as_str() > seen_day && b.remaining_due_cents > 0).map(|b| b.total_due_cents).unwrap_or(0)
                };
                assert_eq!(next_bill(&second_rep), next_bill(&whole_rep), "MOB handoff {conv} {freq} nextBill");
                assert_eq!(second_rep.summary.projected_final_payment_cents, whole_rep.summary.projected_final_payment_cents, "MOB handoff {conv} {freq} finalPmt");
            }
        }
    }
}

// =========================================================================
// Issue #184: AMORTIZED change between payment and refund, skipped month cert, IO refund
// =========================================================================

#[test]
fn issue_184_change_between_payment_and_refund_skipped_cert_and_io_refund() {
    let cases: [(&str, Value); 8] = [
        ("none", json!({})),
        ("forgive_all", json!({"changes": [{"id": "C", "type": "FORGIVE", "effectiveDate": "2026-03-10", "forgiveRemaining": true}]})),
        ("forgive_500", json!({"changes": [{"id": "C", "type": "FORGIVE", "effectiveDate": "2026-03-10", "principalCents": 50_000}]})),
        ("set_aside", json!({"changes": [{"id": "C", "type": "SET_ASIDE", "effectiveDate": "2026-03-10", "principalCents": 100_000}]})),
        ("modify", json!({"changes": [{"id": "C", "type": "MODIFY", "effectiveDate": "2026-03-10", "firstDueDate": "2026-04-01", "paymentCents": 80_000, "payments": 12}]})),
        ("frequency", json!({"changes": [{"id": "C", "type": "FREQUENCY", "effectiveDate": "2026-03-10", "paymentFrequency": "BI_WEEKLY", "firstDueDate": "2026-04-01"}]})),
        ("term", json!({"changes": [{"id": "C", "type": "TERM", "effectiveDate": "2026-03-10", "addPayments": 4, "payment": "RECALCULATE"}]})),
        ("due_date", json!({"changes": [{"id": "C", "type": "DUE_DATE", "effectiveDate": "2026-03-10", "dueDate": "2026-04-01", "newDueDate": "2026-04-10"}]})),
    ];
    for (name, chg) in cases {
        for day in ["2026-03-31", "2026-04-20"] {
            let mut d_twice = vec![pay("F", "2026-02-01", 88_849), pay("M", "2026-03-01", 88_849), pay_with_refund("M2", "2026-03-01", 88_849, "2026-03-20", 88_849)];
            let mut d_once = vec![pay("F", "2026-02-01", 88_849), pay("M", "2026-03-01", 88_849)];
            if day > "2026-04-01" {
                d_twice.push(pay("A", "2026-04-01", 88_849));
                d_once.push(pay("A", "2026-04-01", 88_849));
            }
            let a = eval_cert(&loan_json(AMORTIZED, day, d_twice, chg.clone()));
            let b = eval_cert(&loan_json(AMORTIZED, day, d_once, chg.clone()));
            assert_eq!(a.summary.payoff_quote_cents, b.summary.payoff_quote_cents, "{name} {day}");
            assert_eq!(a.summary.total_past_due_cents, b.summary.total_past_due_cents, "{name} {day}");
            assert_eq!(a.highlights.days_past_due, b.highlights.days_past_due, "{name} {day}");
        }
    }

    // forgiveRemaining + earlier RATE change must STILL stay forgiven ($0.00)
    let forg_rate = loan_json(
        AMORTIZED,
        "2026-03-31",
        vec![pay("F", "2026-02-01", 88_849), pay("M", "2026-03-01", 88_849), pay_with_refund("M2", "2026-03-01", 88_849, "2026-03-20", 88_849)],
        json!({"changes": [
            {"id": "R", "type": "RATE", "effectiveDate": "2026-03-05", "annualRatePct": 15.0},
            {"id": "F", "type": "FORGIVE", "effectiveDate": "2026-03-10", "forgiveRemaining": true},
        ]}),
    );
    assert_eq!(eval_cert(&forg_rate).summary.payoff_quote_cents, 0);

    // Point 2: Skipped month + partial refund certifies
    let skipped = loan_json(
        AMORTIZED,
        "2026-03-20",
        vec![pay_with_refund("P", "2026-02-10", 50_000, "2026-02-20", 40_000)],
        json!({"contractPaymentCents": Value::Null, "skippedPeriods": [2]}),
    );
    let sk_zero = eval_cert(&loan_json(AMORTIZED, "2026-03-20", vec![], json!({"contractPaymentCents": Value::Null, "skippedPeriods": [2]})));
    assert_eq!(eval_cert(&skipped).summary.payoff_quote_cents, sk_zero.summary.payoff_quote_cents - 10_000);

    // Point 3: Interest-only months + full refund across all 3 models (with and without per-term fee)
    for model in MODELS {
        let r_io = eval_cert(&loan_json(
            model,
            "2026-02-05",
            vec![pay_with_refund("P", "2026-01-15", 50_000, "2026-01-20", 50_000)],
            json!({"contractPaymentCents": Value::Null, "interestOnlyPeriods": 2}),
        ));
        assert_eq!(r_io.bills.iter().map(|b| b.total_paid_cents).sum::<i64>(), 0, "{model}");
        let r_io_fee = eval_cert(&loan_json(
            model,
            "2026-02-05",
            vec![pay_with_refund("P", "2026-01-06", 88_500, "2026-01-15", 86_800)],
            json!({
                "contractPaymentCents": Value::Null,
                "interestOnlyPeriods": 2,
                "perTermFees": [{"period": 1, "feeCents": 2_500}],
            }),
        ));
        assert_eq!(r_io_fee.bills.iter().map(|b| b.total_paid_cents).sum::<i64>(), 1_700, "{model}");
    }
}

// =========================================================================
// Issue #185: Money paid ahead before MODIFY or FREQUENCY stays counted
// =========================================================================

#[test]
fn issue_185_money_paid_before_modify_or_frequency_all_models() {
    let paid = [pay("F", "2026-02-01", 88_849), pay("M", "2026-03-01", 88_849)];
    let agreements: [(&str, Value); 2] = [
        ("MODIFY", json!([{"id": "C", "effectiveDate": "2026-03-10", "type": "MODIFY", "firstDueDate": "2026-04-01", "paymentCents": 80_000, "payments": 12}])),
        ("FREQUENCY", json!([{"id": "C", "effectiveDate": "2026-03-10", "type": "FREQUENCY", "paymentFrequency": "BI_WEEKLY", "firstDueDate": "2026-04-01"}])),
    ];
    for (name, chg) in &agreements {
        // AMORTIZED: $100, $500, $888.49 on Mar 5 before agreement on Mar 10
        for cents in [10_000, 50_000, 88_849] {
            let mut deps = paid.to_vec();
            deps.push(pay("X", "2026-03-05", cents));
            let wo = eval_cert(&loan_json(AMORTIZED, "2026-03-10", paid.to_vec(), json!({"changes": chg}))).summary.payoff_quote_cents;
            let wi = eval_cert(&loan_json(AMORTIZED, "2026-03-10", deps, json!({"changes": chg}))).summary.payoff_quote_cents;
            let less = wo - wi;
            assert!(less >= cents && less as f64 <= (cents as f64) * 1.0031 + 1.0, "{name} {cents}: {less}");
        }
        // MOB pre-bill window: $500/$888.49 on Mar 20, agreement on Mar 25 -> April charged once
        let mob_chg = if *name == "MODIFY" {
            json!([{"id": "C", "effectiveDate": "2026-03-25", "type": "MODIFY", "firstDueDate": "2026-04-01", "paymentCents": 80_000, "payments": 12}])
        } else {
            json!([{"id": "C", "effectiveDate": "2026-03-25", "type": "FREQUENCY", "paymentFrequency": "BI_WEEKLY", "firstDueDate": "2026-04-01"}])
        };
        for cents in [50_000, 88_849] {
            let mut deps = paid.to_vec();
            deps.push(pay("X", "2026-03-20", cents));
            let plain = eval_cert(&loan_json(MONTHLY, "2026-04-01", deps.clone(), json!({})));
            let with_c = eval_cert(&loan_json(MONTHLY, "2026-04-01", deps, json!({"changes": mob_chg})));
            assert_eq!(with_c.summary.payoff_quote_cents, plain.summary.payoff_quote_cents, "MOB {name} {cents}");
            for model in MODELS {
                let _ = eval_cert(&loan_json(model, "2026-03-25", vec![paid[0].clone(), paid[1].clone(), pay("X", "2026-03-20", cents)], json!({"changes": mob_chg})));
            }
        }
        // Per-term fee paid ahead on replaced April bill counts in full
        let ptf = json!({"perTermFees": [{"period": 2, "feeCents": 500}, {"period": 3, "feeCents": 500}, {"period": 4, "feeCents": 500}], "changes": chg});
        let p_deps = vec![pay("F", "2026-02-01", 88_849), pay("M", "2026-03-01", 89_349)];
        let mut p_deps_x = p_deps.clone();
        p_deps_x.push(pay("X", "2026-03-05", 89_349));
        let less = eval_cert(&loan_json(AMORTIZED, "2026-03-10", p_deps, ptf.clone())).summary.payoff_quote_cents
            - eval_cert(&loan_json(AMORTIZED, "2026-03-10", p_deps_x, ptf)).summary.payoff_quote_cents;
        assert!(less >= 89_349 - 500, "{name} perTermFees: {less}");
    }

    // Gap check: replaced bill's stale added-interest bill-gap credit must not corrupt a later refund
    let gap_mod = loan_json(
        AMORTIZED,
        "2026-04-20",
        vec![
            pay("F", "2026-02-01", 88_849),
            pay("M", "2026-03-01", 88_849),
            pay_with_refund("X", "2026-03-05", 50_000, "2026-03-20", 10_000),
        ],
        json!({
            "interestAdjustments": [{"id": "I", "effectiveDate": "2026-02-10", "amountCents": 5_000}],
            "changes": [{"id": "C", "effectiveDate": "2026-03-10", "type": "MODIFY", "firstDueDate": "2026-04-01", "paymentCents": 80_000, "payments": 12}],
        }),
    );
    let _ = eval_cert(&gap_mod);

    // MOB 31-day month (ACTUAL_365 & ACTUAL_360): FREQUENCY preserves 1/old_freq (1/12) on whole transition month
    for conv in ["ACTUAL_365", "ACTUAL_360"] {
        let base_31 = json!({
            "startDate": "2025-11-06",
            "principalCents": 2_000_000,
            "annualRatePct": 18.0,
            "termMonths": 12,
            "contractPaymentCents": Value::Null,
            "convention": conv,
        });
        let plan = eval_cert(&loan_json(MONTHLY, "2025-11-06", vec![], base_31.clone())).bills;
        let deps_31: Vec<Value> = plan[..2]
            .iter()
            .enumerate()
            .map(|(k, b)| pay(&format!("P{k}"), &b.due_date, b.total_due_cents))
            .collect();
        let mut with_frq = base_31.clone();
        with_frq["changes"] = json!([{
            "id": "C",
            "effectiveDate": "2026-01-12",
            "type": "FREQUENCY",
            "paymentFrequency": "BI_WEEKLY",
            "firstDueDate": "2026-02-06",
        }]);
        let po_plain = eval_cert(&loan_json(MONTHLY, "2026-02-06", deps_31.clone(), base_31))
            .summary
            .payoff_quote_cents;
        let po_frq = eval_cert(&loan_json(MONTHLY, "2026-02-06", deps_31, with_frq))
            .summary
            .payoff_quote_cents;
        assert_eq!(po_frq, po_plain, "MOB {conv} 31-day FREQUENCY must match 1/12 exact");
    }
}

// =========================================================================
// Issue #186: FREQUENCY level payments, waiting interest, deferred carry, late bill, causality
// =========================================================================

#[test]
fn issue_186_frequency_level_waiting_interest_deferred_late_and_causality() {
    let paid = [pay("F", "2026-02-01", 88_849), pay("M", "2026-03-01", 88_849)];
    // Case 1: Monthly stays monthly -> payment stays $888.49 in all 3 models
    for model in MODELS {
        for day in ["2026-03-02", "2026-03-10", "2026-03-25", "2026-03-31"] {
            let r = eval_cert(&loan_json(
                model,
                day,
                paid.to_vec(),
                json!({"changes": [{"id": "C", "effectiveDate": day, "type": "FREQUENCY", "paymentFrequency": "MONTHLY", "firstDueDate": "2026-04-01"}]}),
            ));
            assert_eq!(r.bills[2].total_due_cents, 88_849, "{model} {day}");
        }
    }

    // Case 2: AMORTIZED waiting interest (added interest, skipped month, opening waiting interest)
    let freq_bi = json!([{"id": "C", "effectiveDate": "2026-03-10", "type": "FREQUENCY", "paymentFrequency": "BI_WEEKLY", "firstDueDate": "2026-04-01"}]);
    for day in ["2026-03-10", "2026-03-31", "2026-04-01"] {
        let base_ia = json!({"interestAdjustments": [{"id": "A", "effectiveDate": "2026-03-03", "amountCents": 2_000}]});
        let with_f = json!({"interestAdjustments": [{"id": "A", "effectiveDate": "2026-03-03", "amountCents": 2_000}], "changes": freq_bi});
        assert_eq!(
            eval_cert(&loan_json(AMORTIZED, day, paid.to_vec(), with_f)).summary.payoff_quote_cents,
            eval_cert(&loan_json(AMORTIZED, day, paid.to_vec(), base_ia)).summary.payoff_quote_cents,
            "added interest {day}"
        );
    }
    for skip_rule in ["AT_END", "NEXT_BILL", "NEXT_PAYMENTS"] {
        let sk = json!({"id": "S", "effectiveDate": "2026-02-10", "type": "SKIP", "dueDate": "2026-03-01", "interest": skip_rule});
        for day in ["2026-03-10", "2026-03-31", "2026-04-01"] {
            let wo = eval_cert(&loan_json(AMORTIZED, day, vec![paid[0].clone()], json!({"changes": [sk.clone()]}))).summary.payoff_quote_cents;
            let wi = eval_cert(&loan_json(AMORTIZED, day, vec![paid[0].clone()], json!({"changes": [sk.clone(), freq_bi[0].clone()]}))).summary.payoff_quote_cents;
            assert_eq!(wi, wo, "skip {skip_rule} {day}");
        }
    }
    for field in ["unpaidInterestCents", "nextBillDeferredInterestCents", "atEndDeferredInterestCents"] {
        for day in ["2026-03-10", "2026-03-31", "2026-04-01"] {
            let op = json!({
                "asOf": "2026-03-01",
                "principalCents": 841_514,
                "paymentsLeft": 10,
                "nextDueDate": "2026-04-01",
                field: 5_000,
            });
            let base = json!({"startDate": "2026-03-01", "principalCents": 841_514, "termMonths": 10, "opening": op.clone()});
            let with_f = json!({"startDate": "2026-03-01", "principalCents": 841_514, "termMonths": 10, "opening": op, "changes": freq_bi});
            assert_eq!(
                eval_cert(&loan_json(AMORTIZED, day, vec![], with_f)).summary.payoff_quote_cents,
                eval_cert(&loan_json(AMORTIZED, day, vec![], base)).summary.payoff_quote_cents,
                "{field} {day}"
            );
        }
    }

    // Case 3: AMORTIZED weekly payment smaller than first bill's interest carries remainder in dc_list
    for (day, right) in [("2026-03-10", 966_916), ("2026-03-31", 979_731), ("2026-04-01", 980_372)] {
        let r = eval_cert(&loan_json(
            AMORTIZED,
            day,
            vec![pay("F", "2026-02-01", 39_233), pay("M", "2026-03-01", 39_233)],
            json!({
                "annualRatePct": 24.0,
                "termMonths": 36,
                "contractPaymentCents": 39_233,
                "changes": [{"id": "C", "effectiveDate": "2026-03-10", "type": "FREQUENCY", "paymentFrequency": "WEEKLY", "firstDueDate": "2026-04-01"}],
            }),
        ));
        assert_eq!(r.summary.payoff_quote_cents, right, "weekly neg-am {day}");
    }

    // Case 4: Earlier rate change keeps old rate for earlier days + future rate change does not leak backward
    for (day, right) in [("2026-03-25", 848_948), ("2026-03-31", 851_052), ("2026-04-01", 851_472)] {
        let r = eval_cert(&loan_json(
            AMORTIZED,
            day,
            paid.to_vec(),
            json!({"changes": [
                {"id": "R", "effectiveDate": "2026-03-20", "type": "RATE", "annualRatePct": 18.0},
                {"id": "C", "effectiveDate": "2026-03-25", "type": "FREQUENCY", "paymentFrequency": "BI_WEEKLY", "firstDueDate": "2026-04-01"},
            ]}),
        ));
        assert_eq!(r.summary.payoff_quote_cents, right, "rate before freq {day}");
    }
    let no_fut = eval_cert(&loan_json(AMORTIZED, "2026-03-25", paid.to_vec(), json!({"changes": [{"id": "C", "effectiveDate": "2026-03-25", "type": "FREQUENCY", "paymentFrequency": "BI_WEEKLY", "firstDueDate": "2026-04-01"}]})));
    let with_fut = eval_cert(&loan_json(AMORTIZED, "2026-03-25", paid.to_vec(), json!({"changes": [
        {"id": "C", "effectiveDate": "2026-03-25", "type": "FREQUENCY", "paymentFrequency": "BI_WEEKLY", "firstDueDate": "2026-04-01"},
        {"id": "R", "effectiveDate": "2026-03-28", "type": "RATE", "annualRatePct": 24.0},
    ]})));
    assert_eq!(with_fut.summary.payoff_quote_cents, no_fut.summary.payoff_quote_cents, "future RATE must not leak into earlier FREQUENCY");

    // Case 5: Late bill in DSI & MOB
    // - DSI: MODIFY and FREQUENCY MONTHLY both yield 89_002; BI_WEEKLY certifies.
    // - MOB: post-#170 MODIFY books the 22-day pre_stub (6,828c -> 89_002 KEEP, 88_932 FORGIVE);
    //   FREQUENCY MONTHLY preserves the #170 whole-month clock (88_932); BI_WEEKLY certifies.
    {
        let d_mod = eval_cert(&loan_json(
            DAILY,
            "2026-03-23",
            vec![pay("F", "2026-03-01", 88_849)],
            json!({"changes": [{"id": "C", "effectiveDate": "2026-03-23", "type": "MODIFY", "firstDueDate": "2026-04-01", "payments": 10}]}),
        ));
        let d_frq = eval_cert(&loan_json(
            DAILY,
            "2026-03-23",
            vec![pay("F", "2026-03-01", 88_849)],
            json!({"changes": [{"id": "C", "effectiveDate": "2026-03-23", "type": "FREQUENCY", "paymentFrequency": "MONTHLY", "firstDueDate": "2026-04-01"}]}),
        ));
        let _ = eval_cert(&loan_json(
            DAILY,
            "2026-03-23",
            vec![pay("F", "2026-03-01", 88_849)],
            json!({"changes": [{"id": "C", "effectiveDate": "2026-03-23", "type": "FREQUENCY", "paymentFrequency": "BI_WEEKLY", "firstDueDate": "2026-04-01"}]}),
        ));
        assert_eq!(d_mod.bills[2..].iter().map(|b| b.total_due_cents).collect::<Vec<_>>(), vec![89_002; 10], "DAILY MODIFY");
        assert_eq!(d_frq.bills[2..].iter().map(|b| b.total_due_cents).collect::<Vec<_>>(), vec![89_002; 10], "DAILY FREQUENCY");

        let m_mod = eval_cert(&loan_json(
            MONTHLY,
            "2026-03-23",
            vec![pay("F", "2026-03-01", 88_849)],
            json!({"changes": [{"id": "C", "effectiveDate": "2026-03-23", "type": "MODIFY", "firstDueDate": "2026-04-01", "payments": 10}]}),
        ));
        let m_frq = eval_cert(&loan_json(
            MONTHLY,
            "2026-03-23",
            vec![pay("F", "2026-03-01", 88_849)],
            json!({"changes": [{"id": "C", "effectiveDate": "2026-03-23", "type": "FREQUENCY", "paymentFrequency": "MONTHLY", "firstDueDate": "2026-04-01"}]}),
        ));
        let m_bi = eval_cert(&loan_json(
            MONTHLY,
            "2026-03-23",
            vec![pay("F", "2026-03-01", 88_849)],
            json!({"changes": [{"id": "C", "effectiveDate": "2026-03-23", "type": "FREQUENCY", "paymentFrequency": "BI_WEEKLY", "firstDueDate": "2026-04-01"}]}),
        ));
        assert_eq!(m_mod.bills[2..].iter().map(|b| b.total_due_cents).collect::<Vec<_>>(), vec![89_002; 10], "MONTHLY MODIFY KEEP");
        assert_eq!(m_frq.bills[2..].iter().map(|b| b.total_due_cents).collect::<Vec<_>>(), vec![88_932; 10], "MONTHLY FREQUENCY MONTHLY");
        // Post-#170: March is billed as a full month ($84.23) rather than 1/26th ($38.88).
        let bi_pmts: Vec<i64> = m_bi.bills[2..].iter().map(|b| b.total_due_cents).collect();
        assert_eq!(bi_pmts.len(), 20, "MONTHLY FREQUENCY BI_WEEKLY count");
        assert_eq!(&bi_pmts[..19], &vec![44_423; 19][..], "MONTHLY FREQUENCY BI_WEEKLY first 19");
        assert_eq!(bi_pmts[19], 44_415, "MONTHLY FREQUENCY BI_WEEKLY last");

        // Post-snapshot open-bills closure replay handles all 3 unpaidInterest modes on BOTH DAILY and MONTHLY
        for model in [DAILY, MONTHLY] {
            for rule in ["KEEP", "FORGIVE", "ADD_TO_PRINCIPAL"] {
                let r = eval_cert(&loan_json(
                    model,
                    "2026-03-23",
                    vec![pay("F", "2026-03-01", 88_849)],
                    json!({"changes": [{"id": "C", "effectiveDate": "2026-03-23", "type": "MODIFY", "firstDueDate": "2026-04-01", "payments": 10, "unpaidInterest": rule}]}),
                ));
                if model == MONTHLY && rule == "FORGIVE" {
                    // Forgiving the 22-day 6,828c pre_stub amortizes 842,302 over 10 months (first period 8d = 2,246c).
                    let pmts: Vec<i64> = r.bills[2..].iter().map(|b| b.total_due_cents).collect();
                    assert_eq!(&pmts[..9], &vec![88_286; 9][..], "MONTHLY MODIFY FORGIVE first 9");
                    assert_eq!(pmts[9], 88_290, "MONTHLY MODIFY FORGIVE last");
                }
            }
        }
    }
}

// =========================================================================
// Issue #187: Running list 6 fixes (Items #1, #3, #4b, #5, #12) & paymentFrequency handoff
// =========================================================================

#[test]
fn issue_187_running_list_6_fixes_and_payment_frequency_handoff() {
    use twinpencils_core::formal_proofs::verify_servicing_report_invariants;

    let paid = [pay("F", "2026-02-01", 88_849), pay("M", "2026-03-01", 88_849)];

    // Item #1: MOB moved due date (long month) + duplicate payment & refund keeps WHOLE_PERIOD cap ($8,527.34).
    {
        let chg = json!({
            "changes": [{"id": "C", "type": "DUE_DATE", "effectiveDate": "2026-03-05", "dueDate": "2026-04-01", "newDueDate": "2026-04-10"}]
        });
        let mut twice = paid.to_vec();
        twice.push(pay_with_refund("again", "2026-03-01", 88_849, "2026-03-20", 88_849));
        let a = eval_cert(&loan_json(MONTHLY, "2026-04-20", twice.clone(), chg.clone()));
        let b = eval_cert(&loan_json(MONTHLY, "2026-04-20", paid.to_vec(), chg.clone()));
        assert_eq!(a.summary.payoff_quote_cents, 852_734, "Item #1 exact payoff");
        assert_eq!(a.summary.payoff_quote_cents, b.summary.payoff_quote_cents, "Item #1 matches control");

        // Negative regression: full BY_DAYS on a 40-day moved month uses actual daily accrual (not capped to 1/12).
        let by_days_full_chg = json!({
            "partialMonths": "BY_DAYS",
            "changes": [{"id": "C", "type": "DUE_DATE", "effectiveDate": "2026-03-05", "dueDate": "2026-04-01", "newDueDate": "2026-04-10"}]
        });
        let bd_full = eval_cert(&loan_json(MONTHLY, "2026-04-20", twice.clone(), by_days_full_chg));
        assert!(
            bd_full.summary.payoff_quote_cents > b.summary.payoff_quote_cents,
            "BY_DAYS periodLength on 40-day moved month must not be capped below actual daily accrual: bd={} ctrl={}",
            bd_full.summary.payoff_quote_cents,
            b.summary.payoff_quote_cents
        );

        // ADR 0007 / #381 Point 10: periodLength WHOLE + extraPrincipal BY_DAYS shares 1/12 across the moved month.
        let by_days_extra_chg = json!({
            "partialMonths": {"periodLength": "WHOLE", "extraPrincipal": "BY_DAYS"},
            "changes": [{"id": "C", "type": "DUE_DATE", "effectiveDate": "2026-03-05", "dueDate": "2026-04-01", "newDueDate": "2026-04-10"}]
        });
        let bd_whole_share = eval_cert(&loan_json(MONTHLY, "2026-04-20", twice, by_days_extra_chg));
        assert!(
            bd_whole_share.summary.payoff_quote_cents <= b.summary.payoff_quote_cents,
            "periodLength WHOLE + extraPrincipal BY_DAYS split on moved month shares 1/12: bd={} ctrl={}",
            bd_whole_share.summary.payoff_quote_cents,
            b.summary.payoff_quote_cents
        );
    }

    // Item #3: perTermFees ($5 x 12) + $1,000 early payment -> sf + si + sp == td on every bill across all 3 models.
    {
        let ptf: Vec<Value> = (1..=12)
            .map(|p| json!({"period": p, "feeCents": 500, "label": "Fee"}))
            .collect();
        for (model, more) in [
            (DAILY, json!({"perTermFees": ptf.clone()})),
            (MONTHLY, json!({"perTermFees": ptf.clone()})),
            (AMORTIZED, json!({"perTermFees": ptf, "convertExcessToPrincipal": true})),
        ] {
            let r = eval_cert(&loan_json(model, "2026-01-20", vec![pay("p", "2026-01-20", 100_000)], more));
            for b in &r.bills {
                assert_eq!(
                    b.scheduled_fees_cents + b.scheduled_interest_cents + b.scheduled_principal_cents,
                    b.total_due_cents,
                    "Item #3 {model} bill {}",
                    b.bill_no
                );
            }
        }
    }

    // Item #4b: interestAdjustmentCreditToPrincipal: true + -$20 credit + forward refund certifies on all 3 models,
    // plus tamper killer verifying principal drop beyond credit cap fails closed.
    {
        let mut twice = paid.to_vec();
        twice.push(pay_with_refund("again", "2026-03-01", 88_849, "2026-03-20", 88_849));
        let opts = json!({
            "interestAdjustmentCreditToPrincipal": true,
            "interestAdjustments": [{"id": "I", "effectiveDate": "2026-03-10", "amountCents": -2_000, "reason": "credit"}],
        });
        for model in MODELS {
            let inp = loan_json(model, "2026-03-31", twice.clone(), opts.clone());
            let r = eval_cert(&inp);
            if model == MONTHLY {
                assert_eq!(r.summary.remaining_principal_cents, 841_514 - 2_000, "Item #4b MOB prin");
            }
            // Tamper killer: drop principal by 1c more than allowed credit cap -> must fail.
            let mut bad = r.clone();
            bad.summary.remaining_principal_cents -= 1;
            bad.summary.payoff_quote_cents -= 1;
            if model == MONTHLY {
                let c_bad = verify_servicing_report_invariants(&inp, &bad).unwrap();
                assert_eq!(c_bad.status, "INVARIANT_FAILED", "Item #4b tamper killer must reject extra 1c drop");
            }
        }
    }

    // Item #5: AMORTIZED FORGIVE $20 interest + $0 / $1 / $500 payment lowers payoff by exact $20 and certifies.
    {
        let forg = json!({"changes": [{"id": "FG", "type": "FORGIVE", "effectiveDate": "2026-03-10", "interestCents": 2_000}]});
        for amt in [0, 100, 50_000] {
            let mut deps = paid.to_vec();
            if amt > 0 {
                deps.push(pay("X", "2026-03-10", amt));
            }
            let r0 = eval_cert(&loan_json(AMORTIZED, "2026-03-15", deps.clone(), json!({})));
            let r1 = eval_cert(&loan_json(AMORTIZED, "2026-03-15", deps, forg.clone()));
            assert_eq!(r0.summary.payoff_quote_cents - r1.summary.payoff_quote_cents, 2_000, "Item #5 amt={amt}");
        }
    }

    // Item #12: MOB April paid inside 15-day early window (Mar 17) and refunded before due date (Mar 20)
    // unwinds premature whole-month assessment cleanly; re-paying April on Mar 25 also certifies.
    {
        let mut with_rf = paid.to_vec();
        with_rf.push(pay_with_refund("early", "2026-03-17", 88_849, "2026-03-20", 88_849));
        for snap in ["2026-03-20", "2026-03-28", "2026-03-31"] {
            let a = eval_cert(&loan_json(MONTHLY, snap, with_rf.clone(), json!({})));
            let b = eval_cert(&loan_json(MONTHLY, snap, paid.to_vec(), json!({})));
            assert!(
                a.summary.payoff_quote_cents <= b.summary.payoff_quote_cents,
                "Item #12 {snap}: a={} b={}",
                a.summary.payoff_quote_cents,
                b.summary.payoff_quote_cents
            );
        }
        let mut repay = with_rf;
        repay.push(pay("repay", "2026-03-25", 88_849));
        let rr = eval_cert(&loan_json(MONTHLY, "2026-04-01", repay, json!({})));
        assert_eq!(rr.summary.total_past_due_cents, 0, "Item #12 repay current");
        assert_eq!(rr.highlights.days_past_due, 0, "Item #12 repay 0 dpd");
    }

    // Missing #2: closingSnapshot.paymentFrequency carried automatically across all 3 models.
    {
        let hand_over = "2026-03-18";
        let seen_day = "2026-04-25";
        let chg = json!({
            "changes": [{"id": "FR", "type": "FREQUENCY", "effectiveDate": "2026-03-10", "paymentFrequency": "BI_WEEKLY", "firstDueDate": "2026-04-01"}]
        });
        for model in MODELS {
            let whole = eval_cert(&loan_json(model, seen_day, paid.to_vec(), chg.clone()));
            let first = eval_cert(&loan_json(model, hand_over, paid.to_vec(), chg.clone()));
            assert_eq!(
                first.closing_snapshot.payment_frequency.map(|f| format!("{f:?}")),
                Some("BiWeekly".to_string()),
                "closingSnapshot.paymentFrequency missing for {model}"
            );
            // Intentionally omit top-level paymentFrequency (defaults to Monthly): engine must read opening.paymentFrequency.
            let second_in: ServicingLoanInput = serde_json::from_value(json!({
                "id": "L",
                "name": "L",
                "startDate": hand_over,
                "snapshotDate": seen_day,
                "principalCents": first.closing_snapshot.principal_cents,
                "annualRatePct": 12.0,
                "termMonths": first.closing_snapshot.payments_left,
                "contractPaymentCents": first.closing_snapshot.regular_payment_cents,
                "billingModel": model,
                "convention": "THIRTY_360",
                "roundingMode": "ROUND_HALF_UP",
                "allocationStrategy": "FIFO",
                "opening": first.closing_snapshot,
                "deposits": [],
            }))
            .unwrap();
            let second = eval_cert(&second_in);
            assert_eq!(second.summary.payoff_quote_cents, whole.summary.payoff_quote_cents, "auto freq handoff {model} payoff");
            assert_eq!(second.summary.remaining_principal_cents, whole.summary.remaining_principal_cents, "auto freq handoff {model} prin");
            assert_eq!(second.summary.total_past_due_cents, whole.summary.total_past_due_cents, "auto freq handoff {model} pastDue");
            assert_eq!(second.highlights.days_past_due, whole.highlights.days_past_due, "auto freq handoff {model} dpd");
        }
    }

    // Option B: MONTHLY_ON_BALANCE mid-month MODIFY with later firstDueDate persists currentPeriodForcedByDays
    // so handoff matches the one-piece evaluation to the exact cent and certifies.
    {
        let hand_over = "2026-03-25";
        let seen_day = "2026-05-05";
        let chg = json!({
            "changes": [{
                "id": "MOD",
                "type": "MODIFY",
                "effectiveDate": "2026-03-10",
                "firstDueDate": "2026-04-15",
                "payments": 10
            }]
        });
        let whole = eval_cert(&loan_json(MONTHLY, seen_day, paid.to_vec(), chg.clone()));
        let first = eval_cert(&loan_json(MONTHLY, hand_over, paid.to_vec(), chg));
        assert!(
            first.closing_snapshot.current_period_forced_by_days,
            "closingSnapshot.currentPeriodForcedByDays must be true for open MOB MODIFY transition period"
        );
        let second_in: ServicingLoanInput = serde_json::from_value(json!({
            "id": "L",
            "name": "L",
            "startDate": hand_over,
            "snapshotDate": seen_day,
            "principalCents": first.closing_snapshot.principal_cents,
            "annualRatePct": 12.0,
            "termMonths": first.closing_snapshot.payments_left,
            "contractPaymentCents": first.closing_snapshot.regular_payment_cents,
            "billingModel": MONTHLY,
            "convention": "THIRTY_360",
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "opening": first.closing_snapshot,
            "deposits": [],
        }))
        .unwrap();
        let second = eval_cert(&second_in);
        assert_eq!(second.summary.payoff_quote_cents, whole.summary.payoff_quote_cents, "forced_by_days handoff payoff");
        assert_eq!(second.summary.remaining_principal_cents, whole.summary.remaining_principal_cents, "forced_by_days handoff prin");
        assert_eq!(
            second.summary.projected_final_payment_cents,
            whole.summary.projected_final_payment_cents,
            "forced_by_days handoff projectedFinalPayment"
        );
    }
}
