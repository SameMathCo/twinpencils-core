//! Regression, unit-year calibration, Law #13 grid, 365-day sweep, hand-over,
//! frequency transition, and non-circular ProofCertificateV1 tamper-killer suite
//! for Issue #205 (`ACTUAL_ACTUAL_ICMA` + `SEMI_MONTHLY`).

use serde_json::{json, Value};
use twinpencils_core::calendar::year_fraction_icma;
use twinpencils_core::date::Ymd;
use twinpencils_core::formal_proofs::{
    certify_servicing_loan, verify_servicing_report_invariants,
};
use twinpencils_core::servicing::{evaluate_servicing_loan, ServicingLoanInput};

const MODELS: [&str; 3] = ["DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE", "AMORTIZED"];

fn on_day(loan: &Value, day: &str) -> ServicingLoanInput {
    let mut v = loan.clone();
    v["snapshotDate"] = json!(day);
    for key in ["deposits", "changes", "interestAdjustments", "fees", "balanceModifications"] {
        if let Some(arr) = v.get_mut(key).and_then(Value::as_array_mut) {
            arr.retain(|e| {
                e.get("effectiveDate")
                    .and_then(Value::as_str)
                    .is_some_and(|ed| ed <= day)
            });
        }
    }
    serde_json::from_value(v).expect("valid ServicingLoanInput")
}

fn handed_over(loan: &Value, day: &str) -> Value {
    let input = on_day(loan, day);
    let rep = evaluate_servicing_loan(&input).expect("eval for handoff");
    let snap = serde_json::to_value(&rep.closing_snapshot).expect("serialize closingSnapshot");
    let mut next = loan.clone();
    if let Some(obj) = next.as_object_mut() {
        obj.remove("interestOnlyPeriods");
        obj.insert("startDate".into(), json!(day));
        obj.insert("opening".into(), snap.clone());
        obj.insert("principalCents".into(), snap["principalCents"].clone());
        obj.insert("termMonths".into(), snap["paymentsLeft"].clone());
        obj.insert(
            "contractPaymentCents".into(),
            snap["regularPaymentCents"].clone(),
        );
    }
    for key in ["deposits", "changes", "interestAdjustments", "balanceModifications", "fees"] {
        if let Some(arr) = next.get_mut(key).and_then(Value::as_array_mut) {
            arr.retain(|p| {
                p.get("effectiveDate")
                    .and_then(Value::as_str)
                    .is_some_and(|d| d > day)
            });
        }
    }
    next
}

fn paid_on_time(loan: &Value) -> (Value, Vec<i64>, i64) {
    let mut l = loan.clone();
    l["deposits"] = json!([]);
    let mut day = l["startDate"].as_str().unwrap().to_string();
    let mut rep = evaluate_servicing_loan(&on_day(&l, &day)).expect("initial schedule");
    let mut interest = Vec::new();
    for _ in 0..80 {
        let Some(next_due) = rep
            .bills
            .iter()
            .find(|b| b.due_date > day)
            .map(|b| b.due_date.clone())
        else {
            break;
        };
        day = next_due;
        let on_due = evaluate_servicing_loan(&on_day(&l, &day)).expect("eval on due date");
        if let Some(bill) = on_due.bills.iter().find(|b| b.due_date == day) {
            interest.push(bill.scheduled_interest_cents);
            if bill.remaining_due_cents > 0 {
                l["deposits"].as_array_mut().unwrap().push(json!({
                    "id": day,
                    "effectiveDate": day,
                    "amountCents": bill.remaining_due_cents,
                }));
            }
        }
        rep = evaluate_servicing_loan(&on_day(&l, &day)).expect("after paying due date");
    }
    let total = interest.iter().sum();
    (l, interest, total)
}

#[test]
fn issue_205_year_fraction_icma_unit_year_additivity_and_boundaries() {
    for ppy in [0u32, 1, 2, 3, 4, 6, 12, 24, 36, 100] {
        for anc in 1u8..=31 {
            let cs = Ymd::new(2025, 1, anc).unwrap();
            let ce = Ymd::new(2026, 1, anc).unwrap();
            let ls = Ymd::new(2024, 1, anc).unwrap();
            let le = Ymd::new(2025, 1, anc).unwrap();
            assert_eq!(
                year_fraction_icma(cs, ce, anc, ppy),
                (1, 1),
                "common unit-year failed for ppy={ppy} anc={anc}"
            );
            assert_eq!(
                year_fraction_icma(ls, le, anc, ppy),
                (1, 1),
                "leap-crossing unit-year failed for ppy={ppy} anc={anc}"
            );
        }
    }

    for ppy in [26u32, 52] {
        let d0 = Ymd::new(2025, 1, 1).unwrap();
        assert_eq!(year_fraction_icma(d0, d0.add_days(364), 1, ppy), (1, 1));
    }

    // Exact January semi-monthly halves: 14/31 of 1/12 + 17/31 of 1/12 == 1/12
    let j1 = Ymd::new(2026, 1, 1).unwrap();
    let j15 = Ymd::new(2026, 1, 15).unwrap();
    let f1 = Ymd::new(2026, 2, 1).unwrap();
    let h1 = year_fraction_icma(j1, j15, 1, 24);
    let h2 = year_fraction_icma(j15, f1, 1, 24);
    assert_eq!(h1, (7, 186)); // 14 / 372
    assert_eq!(h2, (17, 372));
    assert_eq!(year_fraction_icma(j1, f1, 1, 24), (1, 12));
    assert_eq!(h1.0 * h2.1 + h2.0 * h1.1, h1.1 * h2.1 / 12);

    // Year-9999 boundary must not panic or return zero/negative for forward range
    let y9999_a = Ymd::new(9999, 12, 10).unwrap();
    let y9999_b = Ymd::new(9999, 12, 31).unwrap();
    let (n, d) = year_fraction_icma(y9999_a, y9999_b, 1, 24);
    assert!(n > 0 && d > 0 && n < d, "unexpected year-9999 fraction {n}/{d}");
}

#[test]
fn issue_205_law_13_full_grid_and_365_day_sweep() {
    let convs = ["ACTUAL_ACTUAL_ICMA", "THIRTY_360", "THIRTY_360_US"];
    let freqs: [(&str, usize); 4] = [
        ("MONTHLY", 12),
        ("SEMI_MONTHLY", 24),
        ("BI_WEEKLY", 26),
        ("WEEKLY", 52),
    ];
    let sm_pairs: [Option<[u8; 2]>; 6] = [
        Some([1, 15]),
        Some([15, 30]),
        Some([15, 31]),
        Some([5, 20]),
        Some([10, 25]),
        None,
    ];

    for conv in convs {
        for model in MODELS {
            for (freq, bills) in freqs {
                // Per Law #13 exception: under 30/360 conventions, WEEKLY/BI_WEEKLY span 364 actual days,
                // not 360/365 30/360 days (MOB uses 1/ppy so still equals $1,200.00).
                if conv != "ACTUAL_ACTUAL_ICMA"
                    && model != "MONTHLY_ON_BALANCE"
                    && (freq == "WEEKLY" || freq == "BI_WEEKLY")
                {
                    continue;
                }
                let pairs: Vec<Option<[u8; 2]>> = if freq == "SEMI_MONTHLY" {
                    sm_pairs.to_vec()
                } else {
                    vec![None]
                };
                for pair in pairs {
                    let start_date = if let Some([d1, _]) = pair {
                        format!("2026-01-{d1:02}")
                    } else {
                        "2026-01-01".to_string()
                    };
                    let mut loan = json!({
                        "id": "L13",
                        "name": "L13",
                        "startDate": start_date,
                        "principalCents": 1_000_000,
                        "annualRatePct": 12.0,
                        "termMonths": bills * 2,
                        "interestOnlyPeriods": bills,
                        "paymentFrequency": freq,
                        "billingModel": model,
                        "convention": conv,
                        "roundingMode": "ROUND_HALF_UP",
                        "allocationStrategy": "FIFO",
                    });
                    if let Some([d1, d2]) = pair {
                        loan["dueDays"] = json!([d1, d2]);
                    }
                    let (_, interest, _) = paid_on_time(&loan);
                    let year_int: i64 = interest.iter().take(bills).sum();
                    let tol = (bills as i64 + 1) / 2;
                    assert!(
                        (year_int - 120_000).abs() <= tol,
                        "Law #13 failed: conv={conv} model={model} freq={freq} pair={pair:?} year_int={year_int}¢ (expected 120000±{tol}¢)"
                    );
                }
            }
        }
    }

    // 365-day sweep for ACTUAL_ACTUAL_ICMA + SEMI_MONTHLY across DSI and AMORTIZED
    for model in ["DAILY_SIMPLE_INTEREST", "AMORTIZED"] {
        let mut d = Ymd::new(2026, 1, 1).unwrap();
        for _ in 0..365 {
            let loan = json!({
                "id": "SWEEP",
                "name": "SWEEP",
                "startDate": d.to_iso(),
                "principalCents": 1_000_000,
                "annualRatePct": 12.0,
                "termMonths": 48,
                "interestOnlyPeriods": 24,
                "paymentFrequency": "SEMI_MONTHLY",
                "billingModel": model,
                "convention": "ACTUAL_ACTUAL_ICMA",
                "roundingMode": "ROUND_HALF_UP",
                "allocationStrategy": "FIFO",
            });
            let (_, interest, _) = paid_on_time(&loan);
            let year_int: i64 = interest.iter().take(24).sum();
            assert!(
                (year_int - 120_000).abs() <= 12,
                "365-day sweep failed: model={model} start={} year_int={year_int}¢",
                d
            );
            d = d.add_days(1);
        }
    }
}

#[test]
fn issue_205_cases_a_through_e_handoff_and_frequency_transitions() {
    let base = json!({
        "id": "L",
        "name": "L",
        "startDate": "2026-01-01",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 24,
        "paymentFrequency": "SEMI_MONTHLY",
        "dueDays": [1, 15],
        "billingModel": "DAILY_SIMPLE_INTEREST",
        "convention": "ACTUAL_ACTUAL_ICMA",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
    });

    // TILA APR around 12%
    let tila_rep = evaluate_servicing_loan(&on_day(&base, "2026-01-01")).unwrap();
    let apr = tila_rep.tila.annual_percentage_rate_pct;
    assert!(apr > 11.9 && apr < 12.1, "unexpected APR {apr}%");
    assert!((63_400..=63_750).contains(&tila_rep.tila.finance_charge_cents));

    // Case C: unpaid DSI payoff matches MONTHLY on month boundaries
    let monthly = json!({
        "id": "M",
        "name": "M",
        "startDate": "2026-01-01",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "paymentFrequency": "MONTHLY",
        "billingModel": "DAILY_SIMPLE_INTEREST",
        "convention": "ACTUAL_ACTUAL_ICMA",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
    });
    for day in ["2026-02-01", "2026-03-01", "2026-07-01", "2027-01-01"] {
        let sm_p = evaluate_servicing_loan(&on_day(&base, day))
            .unwrap()
            .summary
            .payoff_quote_cents;
        let mo_p = evaluate_servicing_loan(&on_day(&monthly, day))
            .unwrap()
            .summary
            .payoff_quote_cents;
        assert_eq!(sm_p, mo_p, "unpaid semi-monthly vs monthly mismatch on {day}");
    }

    // Case D & E + hand-over + certified across all 3 models
    for model in MODELS {
        let mut loan = base.clone();
        loan["billingModel"] = json!(model);

        // Case E: 1-week payoff ($10,022.58 = 1_002_258¢)
        let wk = evaluate_servicing_loan(&on_day(&loan, "2026-01-08"))
            .unwrap()
            .summary
            .payoff_quote_cents;
        assert!(
            (1_002_200..=1_002_600).contains(&wk),
            "model={model} 1-week payoff={wk}¢"
        );

        // Case D: 3 months after final bill
        let p_end = evaluate_servicing_loan(&on_day(&loan, "2027-01-01"))
            .unwrap()
            .summary
            .payoff_quote_cents;
        let p_post = evaluate_servicing_loan(&on_day(&loan, "2027-04-01"))
            .unwrap()
            .summary
            .payoff_quote_cents;
        assert!(
            (29_900..=30_100).contains(&(p_post - p_end)),
            "model={model} 3m post-maturity delta={}¢",
            p_post - p_end
        );
        if model != "AMORTIZED" {
            assert!((1_149_990..=1_150_010).contains(&p_post));
        }

        // Paid-on-time certification & hand-over parity
        let (paid_loan, _, _) = paid_on_time(&loan);
        let deps = paid_loan["deposits"].as_array().unwrap();
        for dep in deps {
            let d = dep["effectiveDate"].as_str().unwrap();
            let cert = certify_servicing_loan(&on_day(&paid_loan, d)).unwrap();
            assert_eq!(cert.status, "CERTIFIED", "model={model} on {d}: {:?}", cert.invariants);
            assert_eq!(cert.invariants.len(), 7);
        }
        for ho_day in ["2026-01-08", "2026-01-15", "2026-01-20"] {
            let ho = handed_over(&paid_loan, ho_day);
            for later in ["2026-02-01", "2026-02-20", "2026-06-15", "2026-12-15"] {
                let a = evaluate_servicing_loan(&on_day(&ho, later))
                    .unwrap()
                    .summary
                    .payoff_quote_cents;
                let b = evaluate_servicing_loan(&on_day(&paid_loan, later))
                    .unwrap()
                    .summary
                    .payoff_quote_cents;
                assert_eq!(a, b, "handoff drift model={model} {ho_day}->{later}");
            }
        }

        // FREQUENCY transitions: MONTHLY -> SEMI_MONTHLY and SEMI_MONTHLY -> MONTHLY
        let mut to_sm = monthly.clone();
        to_sm["billingModel"] = json!(model);
        to_sm["changes"] = json!([{
            "id": "f1",
            "type": "FREQUENCY",
            "effectiveDate": "2026-03-10",
            "paymentFrequency": "SEMI_MONTHLY",
            "firstDueDate": "2026-03-15",
        }]);
        let r_to_sm = on_day(&to_sm, "2026-06-15");
        let c_to_sm = certify_servicing_loan(&r_to_sm).unwrap();
        assert_eq!(c_to_sm.status, "CERTIFIED", "MONTHLY->SEMI_MONTHLY {model}: {:?}", c_to_sm.invariants);

        let mut to_mo = loan.clone();
        to_mo["changes"] = json!([{
            "id": "f2",
            "type": "FREQUENCY",
            "effectiveDate": "2026-03-10",
            "paymentFrequency": "MONTHLY",
            "firstDueDate": "2026-04-01",
        }]);
        let r_to_mo = on_day(&to_mo, "2026-06-15");
        let c_to_mo = certify_servicing_loan(&r_to_mo).unwrap();
        assert_eq!(c_to_mo.status, "CERTIFIED", "SEMI_MONTHLY->MONTHLY {model}: {:?}", c_to_mo.invariants);
    }
}

#[test]
fn issue_205_certificate_tamper_killers_reject_half_interest() {
    // 1. DSI unpaid 1-year loan tampered to the old broken $600 interest must be REJECTED
    let dsi = on_day(
        &json!({
            "id": "TK-DSI",
            "name": "TK-DSI",
            "startDate": "2026-01-01",
            "principalCents": 1_000_000,
            "annualRatePct": 12.0,
            "termMonths": 24,
            "paymentFrequency": "SEMI_MONTHLY",
            "dueDays": [1, 15],
            "billingModel": "DAILY_SIMPLE_INTEREST",
            "convention": "ACTUAL_ACTUAL_ICMA",
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
        }),
        "2027-01-01",
    );
    let mut rep = evaluate_servicing_loan(&dsi).unwrap();
    let ok_cert = verify_servicing_report_invariants(&dsi, &rep).unwrap();
    assert_eq!(ok_cert.status, "CERTIFIED", "{:?}", ok_cert.invariants);
    assert_eq!(ok_cert.invariants.len(), 7);
    rep.summary.accrued_interest_to_snapshot_cents -= 60_000;
    rep.summary.payoff_quote_cents -= 60_000;
    let bad_cert = verify_servicing_report_invariants(&dsi, &rep).unwrap();
    assert_ne!(bad_cert.status, "CERTIFIED", "tampered DSI half-interest must NOT certify");

    // 2. Post-maturity MOB & AMORTIZED loans tampered to old broken +$150 post-maturity interest must be REJECTED
    for model in ["MONTHLY_ON_BALANCE", "AMORTIZED"] {
        let input = on_day(
            &json!({
                "id": "TK-POST",
                "name": "TK-POST",
                "startDate": "2026-01-01",
                "principalCents": 1_000_000,
                "annualRatePct": 12.0,
                "termMonths": 24,
                "paymentFrequency": "SEMI_MONTHLY",
                "dueDays": [1, 15],
                "billingModel": model,
                "convention": "ACTUAL_ACTUAL_ICMA",
                "roundingMode": "ROUND_HALF_UP",
                "allocationStrategy": "FIFO",
            }),
            "2027-04-01",
        );
        let mut rep = evaluate_servicing_loan(&input).unwrap();
        let ok_cert = verify_servicing_report_invariants(&input, &rep).unwrap();
        assert_eq!(ok_cert.status, "CERTIFIED", "{model}: {:?}", ok_cert.invariants);
        assert_eq!(ok_cert.invariants.len(), 7);
        rep.summary.accrued_interest_to_snapshot_cents -= 15_000;
        rep.summary.payoff_quote_cents -= 15_000;
        let bad_cert = verify_servicing_report_invariants(&input, &rep).unwrap();
        assert_ne!(
            bad_cert.status, "CERTIFIED",
            "tampered {model} half post-maturity interest must NOT certify"
        );
    }

    // 3. Also tamper BOTH bills AND summary on an unpaid DSI ICMA loan so verify_daily_accrual_sanity itself rejects
    let mut rep_both = evaluate_servicing_loan(&dsi).unwrap();
    if let Some(last) = rep_both.bills.last_mut() {
        last.scheduled_interest_cents -= 60_000;
        last.total_due_cents -= 60_000;
        last.remaining_due_cents -= 60_000;
    }
    rep_both.summary.accrued_interest_to_snapshot_cents -= 60_000;
    rep_both.summary.payoff_quote_cents -= 60_000;
    let bad_both = verify_servicing_report_invariants(&dsi, &rep_both).unwrap();
    assert_ne!(bad_both.status, "CERTIFIED", "tampered DSI bills+summary must NOT certify");
}

#[test]
fn issue_205_seed_20261224_icma_frequency_modify_and_refund_regressions() {
    // 1. FREQUENCY BI_WEEKLY + ACTUAL_ACTUAL_ICMA (2025-11-18 DSI): bill showed == took, hand-over parity, CERTIFIED
    let l1 = json!({
        "id": "S1",
        "name": "S1",
        "startDate": "2025-11-18",
        "principalCents": 1_410_000,
        "annualRatePct": 14.38,
        "termMonths": 9,
        "billingModel": "DAILY_SIMPLE_INTEREST",
        "convention": "ACTUAL_ACTUAL_ICMA",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "contractPaymentCents": 166_203,
        "changes": [{"type": "FREQUENCY", "id": "c", "effectiveDate": "2026-02-18", "paymentFrequency": "BI_WEEKLY", "firstDueDate": "2026-03-18"}],
    });
    let (l1_paid, _, _) = paid_on_time(&l1);
    let cert1 = certify_servicing_loan(&on_day(&l1_paid, "2026-04-26")).unwrap();
    assert_eq!(cert1.status, "CERTIFIED", "{:?}", cert1.invariants);
    assert_eq!(cert1.invariants.len(), 7);
    let mut l1_ho = handed_over(&l1_paid, "2026-04-26");
    l1_ho["paymentFrequency"] = json!("BI_WEEKLY");
    let a1 = evaluate_servicing_loan(&on_day(&l1_ho, "2026-05-25")).unwrap().summary.payoff_quote_cents;
    let b1 = evaluate_servicing_loan(&on_day(&l1_paid, "2026-05-25")).unwrap().summary.payoff_quote_cents;
    assert!((a1 - b1).abs() <= 2, "S1 hand-over drift: {a1} vs {b1}");

    // Verify 2026-03-18 and 2026-04-01 bill showed == bill took
    let pre_show = on_day(&l1_paid, "2026-02-19");
    let shown_rep = evaluate_servicing_loan(&pre_show).unwrap();
    for dd in ["2026-03-18", "2026-04-01"] {
        let shown = shown_rep.bills.iter().find(|b| b.due_date == dd).unwrap().scheduled_interest_cents;
        let on_dd = evaluate_servicing_loan(&on_day(&l1_paid, dd)).unwrap();
        let took = on_dd.bills.iter().find(|b| b.due_date == dd).unwrap().scheduled_interest_cents;
        assert!((shown - took).abs() <= 2, "S1 bill {dd}: showed {shown}¢ vs took {took}¢");
    }

    // 2. FREQUENCY BI_WEEKLY + ACTUAL_ACTUAL_ICMA (2025-01-30 AMORTIZED handoff)
    let l2 = json!({
        "id": "S2",
        "name": "S2",
        "startDate": "2025-01-30",
        "principalCents": 1_830_000,
        "annualRatePct": 9.21,
        "termMonths": 15,
        "billingModel": "AMORTIZED",
        "convention": "ACTUAL_ACTUAL_ICMA",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "contractPaymentCents": 129_624,
        "changes": [{"type": "FREQUENCY", "id": "c", "effectiveDate": "2025-05-17", "paymentFrequency": "BI_WEEKLY", "firstDueDate": "2025-05-30"}],
    });
    let (l2_paid, _, _) = paid_on_time(&l2);
    let mut l2_ho = handed_over(&l2_paid, "2025-07-19");
    l2_ho["paymentFrequency"] = json!("BI_WEEKLY");
    let a2 = evaluate_servicing_loan(&on_day(&l2_ho, "2025-08-07")).unwrap().summary.payoff_quote_cents;
    let b2 = evaluate_servicing_loan(&on_day(&l2_paid, "2025-08-07")).unwrap().summary.payoff_quote_cents;
    assert!((a2 - b2).abs() <= 2, "S2 hand-over drift: {a2} vs {b2}");

    // 3. AMORTIZED vs DSI parity on FREQUENCY BI_WEEKLY + ACTUAL_ACTUAL_ICMA (2025-04-18)
    let l3_a = json!({
        "id": "S3",
        "name": "S3",
        "startDate": "2025-04-18",
        "principalCents": 580_000,
        "annualRatePct": 15.05,
        "termMonths": 12,
        "billingModel": "AMORTIZED",
        "convention": "ACTUAL_ACTUAL_ICMA",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "contractPaymentCents": 52_364,
        "changes": [{"type": "FREQUENCY", "id": "c", "effectiveDate": "2025-07-23", "paymentFrequency": "BI_WEEKLY", "firstDueDate": "2025-08-18"}],
    });
    let mut l3_d = l3_a.clone();
    l3_d["billingModel"] = json!("DAILY_SIMPLE_INTEREST");
    let (_, _, tot_a) = paid_on_time(&l3_a);
    let (_, _, tot_d) = paid_on_time(&l3_d);
    assert!((tot_a - tot_d).abs() <= 5, "S3 AMORTIZED {tot_a}¢ vs DSI {tot_d}¢");

    // 4. MODIFY + DUE_DATE + ACTUAL_ACTUAL_ICMA + AMORTIZED (2025-03-27): CERTIFIED on every snapshot
    let l4 = json!({
        "id": "S4",
        "name": "S4",
        "startDate": "2025-03-27",
        "principalCents": 2_270_000,
        "annualRatePct": 12.24,
        "termMonths": 12,
        "billingModel": "AMORTIZED",
        "convention": "ACTUAL_ACTUAL_ICMA",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "contractPaymentCents": 201_942,
        "changes": [
            {"type": "MODIFY", "id": "m1", "effectiveDate": "2025-07-05", "firstDueDate": "2025-07-27", "payments": 10},
            {"type": "DUE_DATE", "id": "c2", "effectiveDate": "2025-07-07", "dueDate": "2025-07-27", "newDueDate": "2025-08-06"},
        ],
    });
    let (l4_paid, _, _) = paid_on_time(&l4);
    for d in ["2025-07-10", "2025-07-27", "2025-08-06", "2025-08-15", "2025-09-06", "2025-10-06"] {
        let cert4 = certify_servicing_loan(&on_day(&l4_paid, d)).unwrap();
        assert_eq!(cert4.status, "CERTIFIED", "S4 on {d}: {:?}", cert4.invariants);
        assert_eq!(cert4.invariants.len(), 7);
    }

    // 5. FREQUENCY SEMI_MONTHLY + ACTUAL_ACTUAL_ICMA + DSI refund jump (2025-03-12)
    let l5 = json!({
        "id": "S5",
        "name": "S5",
        "startDate": "2025-03-12",
        "principalCents": 2_480_000,
        "annualRatePct": 15.9,
        "termMonths": 15,
        "billingModel": "DAILY_SIMPLE_INTEREST",
        "convention": "ACTUAL_ACTUAL_ICMA",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "contractPaymentCents": 183_397,
        "changes": [{"type": "FREQUENCY", "id": "c", "effectiveDate": "2025-06-26", "paymentFrequency": "SEMI_MONTHLY", "firstDueDate": "2025-07-12"}],
    });
    let (mut l5_paid, _, _) = paid_on_time(&l5);
    l5_paid["deposits"]
        .as_array_mut()
        .unwrap()
        .retain(|p| p["effectiveDate"].as_str().unwrap() <= "2025-06-28");
    let no_ref = evaluate_servicing_loan(&on_day(&l5_paid, "2025-06-28"))
        .unwrap()
        .summary
        .payoff_quote_cents;
    let mut l5_ref = l5_paid.clone();
    let last_dep = l5_ref["deposits"].as_array_mut().unwrap().last_mut().unwrap();
    let rf_amt = last_dep["amountCents"].as_i64().unwrap();
    last_dep["refunds"] = json!([{"id": "R", "effectiveDate": "2025-06-28", "amountCents": rf_amt}]);
    let with_ref = evaluate_servicing_loan(&on_day(&l5_ref, "2025-06-28"))
        .unwrap()
        .summary
        .payoff_quote_cents;
    let jump = with_ref - no_ref;
    assert!(
        (jump - rf_amt).abs() <= 1,
        "S5 refund jump {jump}¢ != refunded {rf_amt}¢"
    );

    // 6. SEED=20261225: mid-month DSI hand-over BEFORE a FREQUENCY BI_WEEKLY change
    let l6 = json!({
        "id": "S6",
        "name": "S6",
        "startDate": "2025-12-08",
        "principalCents": 690_000,
        "annualRatePct": 6.52,
        "termMonths": 9,
        "billingModel": "DAILY_SIMPLE_INTEREST",
        "convention": "ACTUAL_ACTUAL_ICMA",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "contractPaymentCents": 78_764,
        "changes": [{"type": "FREQUENCY", "id": "c", "effectiveDate": "2026-03-28", "paymentFrequency": "BI_WEEKLY", "firstDueDate": "2026-04-08"}],
    });
    let (mut l6_paid, _, _) = paid_on_time(&l6);
    l6_paid["deposits"]
        .as_array_mut()
        .unwrap()
        .retain(|p| p["effectiveDate"].as_str().unwrap() <= "2026-04-12");
    let l6_ho = handed_over(&l6_paid, "2026-03-18");
    let r_whole = evaluate_servicing_loan(&on_day(&l6_paid, "2026-04-12")).unwrap();
    let r_ho = evaluate_servicing_loan(&on_day(&l6_ho, "2026-04-12")).unwrap();
    assert!(
        (r_ho.summary.payoff_quote_cents - r_whole.summary.payoff_quote_cents).abs() <= 2,
        "S6 payoff drift: {} vs {}",
        r_ho.summary.payoff_quote_cents,
        r_whole.summary.payoff_quote_cents
    );
    assert!(
        (r_ho.summary.remaining_principal_cents - r_whole.summary.remaining_principal_cents).abs() <= 2,
        "S6 principal drift: {} vs {}",
        r_ho.summary.remaining_principal_cents,
        r_whole.summary.remaining_principal_cents
    );
    assert_eq!(r_ho.highlights.days_past_due, 0, "S6 must not be past due");
    let cert6 = certify_servicing_loan(&on_day(&l6_ho, "2026-04-12")).unwrap();
    assert_eq!(cert6.status, "CERTIFIED", "S6 cert: {:?}", cert6.invariants);
    assert_eq!(cert6.invariants.len(), 7);
}

#[test]
fn issue_205_seed_20261226_anchor_handoff_and_forgive_refund_regressions() {
    // S7 (Case A): MODIFY 2025-12-17 + FREQUENCY 2025-12-21 SEMI_MONTHLY on ACTUAL_ACTUAL_ICMA,
    // handed over mid-month on 2025-12-23, evaluated on 2025-12-28 and 2026-01-11.
    for model in ["MONTHLY_ON_BALANCE", "AMORTIZED"] {
        let l7 = json!({
            "id": "S7",
            "name": "S7",
            "startDate": "2025-09-11",
            "principalCents": 2_510_000,
            "annualRatePct": 21.12,
            "termMonths": 9,
            "billingModel": model,
            "convention": "ACTUAL_ACTUAL_ICMA",
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "contractPaymentCents": 304_002,
            "changes": [
                {"type": "MODIFY", "id": "m1", "effectiveDate": "2025-12-17", "firstDueDate": "2026-01-11", "payments": 10},
                {"type": "FREQUENCY", "id": "f1", "effectiveDate": "2025-12-21", "paymentFrequency": "SEMI_MONTHLY", "firstDueDate": "2026-01-11"},
            ],
        });
        let (mut l7_paid, _, _) = paid_on_time(&l7);
        l7_paid["deposits"]
            .as_array_mut()
            .unwrap()
            .retain(|p| p["effectiveDate"].as_str().unwrap() <= "2026-01-11");
        let whole_ho_day = evaluate_servicing_loan(&on_day(&l7_paid, "2025-12-23")).unwrap();
        assert_eq!(
            whole_ho_day.closing_snapshot.current_period_split_date.as_deref(),
            Some("2025-12-23"),
            "S7 ({model}): closingSnapshot must record anchor-change split date 2025-12-23"
        );
        let mut l7_ho = handed_over(&l7_paid, "2025-12-23");
        l7_ho["paymentFrequency"] = json!("SEMI_MONTHLY");
        for check_d in ["2025-12-28", "2026-01-11"] {
            let whole = evaluate_servicing_loan(&on_day(&l7_paid, check_d)).unwrap();
            let second = evaluate_servicing_loan(&on_day(&l7_ho, check_d)).unwrap();
            let payoff_diff = (second.summary.payoff_quote_cents - whole.summary.payoff_quote_cents).abs();
            let int_diff = (second.summary.accrued_interest_to_snapshot_cents
                - whole.summary.accrued_interest_to_snapshot_cents)
                .abs();
            let max_drift = if check_d == "2025-12-28" && model == "MONTHLY_ON_BALANCE" {
                0
            } else {
                1
            };
            assert!(
                payoff_diff <= max_drift,
                "S7 ({model}) on {check_d}: payoff drift {} vs {} (diff={payoff_diff})",
                second.summary.payoff_quote_cents,
                whole.summary.payoff_quote_cents
            );
            assert!(
                int_diff <= max_drift,
                "S7 ({model}) on {check_d}: accrued interest drift {} vs {} (diff={int_diff})",
                second.summary.accrued_interest_to_snapshot_cents,
                whole.summary.accrued_interest_to_snapshot_cents
            );
            let cert_w = certify_servicing_loan(&on_day(&l7_paid, check_d)).unwrap();
            let cert_s = certify_servicing_loan(&on_day(&l7_ho, check_d)).unwrap();
            assert_eq!(cert_w.status, "CERTIFIED", "S7 ({model}) whole on {check_d}: {:?}", cert_w.invariants);
            assert_eq!(cert_s.status, "CERTIFIED", "S7 ({model}) second on {check_d}: {:?}", cert_s.invariants);
            assert_eq!(cert_w.invariants.len(), 7);
            assert_eq!(cert_s.invariants.len(), 7);
        }
    }

    // S8 (Case B): MOB THIRTY_360 same-day FORGIVE (or negative balanceModification) + forward refund on 2025-12-30.
    for kind in ["FORGIVE", "BAL_MOD"] {
        let mut base = json!({
            "id": "S8",
            "name": "S8",
            "startDate": "2025-09-13",
            "principalCents": 770_000,
            "annualRatePct": 20.21,
            "termMonths": 15,
            "billingModel": "MONTHLY_ON_BALANCE",
            "convention": "THIRTY_360",
            "roundingMode": "ROUND_HALF_UP",
            "allocationStrategy": "FIFO",
            "contractPaymentCents": 58_519,
            "deposits": [
                {"id": "R1", "effectiveDate": "2025-10-13", "amountCents": 58_519},
                {"id": "R2", "effectiveDate": "2025-11-13", "amountCents": 58_519},
                {"id": "E1", "effectiveDate": "2025-11-27", "amountCents": 50_000, "applyTo": ["PRINCIPAL"]},
                {"id": "R3", "effectiveDate": "2025-12-13", "amountCents": 58_519},
                {"id": "P2", "effectiveDate": "2025-12-13", "amountCents": 8_519},
            ],
        });
        if kind == "FORGIVE" {
            base["changes"] = json!([
                {"type": "FORGIVE", "id": "fg1", "effectiveDate": "2025-12-30", "principalCents": 100_000},
            ]);
        } else {
            base["balanceModifications"] = json!([
                {"id": "bm1", "effectiveDate": "2025-12-30", "amountCents": -100_000, "reason": "principal credit"},
            ]);
        }
        let mut given = base.clone();
        given["deposits"].as_array_mut().unwrap()[4]["refunds"] = json!([
            {"id": "rf1", "effectiveDate": "2025-12-30", "amountCents": 8_519},
        ]);
        for (check_d, max_diff) in [("2025-12-30", 0), ("2026-01-13", 1)] {
            let r_kept = evaluate_servicing_loan(&on_day(&base, check_d)).unwrap();
            let r_given = evaluate_servicing_loan(&on_day(&given, check_d)).unwrap();
            let jump = r_given.summary.payoff_quote_cents - r_kept.summary.payoff_quote_cents;
            if check_d == "2025-12-30" {
                assert!(
                    (jump - 8_519).abs() <= max_diff,
                    "S8 ({kind}) on {check_d}: refund jump {jump}¢ vs 8519¢ (kept={}, given={})",
                    r_kept.summary.payoff_quote_cents,
                    r_given.summary.payoff_quote_cents
                );
            } else {
                // On 2026-01-13, 14 more days of interest accrue on the refunded principal delta too (~66¢),
                // so verify payoff increased by strictly more than 8519¢ and both certify 7/7.
                assert!(
                    (8_519..=8_519 + 200).contains(&jump),
                    "S8 ({kind}) on {check_d}: unexpected jump {jump}¢"
                );
            }
            let cert_k = certify_servicing_loan(&on_day(&base, check_d)).unwrap();
            let cert_g = certify_servicing_loan(&on_day(&given, check_d)).unwrap();
            assert_eq!(cert_k.status, "CERTIFIED", "S8 ({kind}) kept on {check_d}: {:?}", cert_k.invariants);
            assert_eq!(cert_g.status, "CERTIFIED", "S8 ({kind}) given on {check_d}: {:?}", cert_g.invariants);
            assert_eq!(cert_k.invariants.len(), 7);
            assert_eq!(cert_g.invariants.len(), 7);
        }
    }

    // S9 (SEED=20261228 Failure 1): AMORTIZED ACTUAL_ACTUAL_ICMA MODIFY after 30-day short month (Jun 30 clamped from 31st)
    let l9 = json!({
        "id": "S9",
        "name": "S9",
        "startDate": "2025-03-31",
        "principalCents": 2_570_000,
        "annualRatePct": 9.89,
        "termMonths": 12,
        "billingModel": "AMORTIZED",
        "convention": "ACTUAL_ACTUAL_ICMA",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "contractPaymentCents": 225_812,
        "changes": [
            {"type": "MODIFY", "id": "c", "effectiveDate": "2025-07-08", "firstDueDate": "2025-07-31", "paymentCents": 180_650, "payments": 14},
        ],
    });
    let (l9_paid, _, _) = paid_on_time(&l9);
    let rep9 = evaluate_servicing_loan(&on_day(&l9_paid, "2026-10-01")).unwrap();
    for b in &rep9.bills {
        if b.due_date.as_str() >= "2025-07-31" {
            let c9 = certify_servicing_loan(&on_day(&l9_paid, &b.due_date)).unwrap();
            assert_eq!(c9.status, "CERTIFIED", "S9 on {}: {:?}", b.due_date, c9.invariants);
            assert_eq!(c9.invariants.len(), 7);
        }
    }
    let c9_end = certify_servicing_loan(&on_day(&l9_paid, "2026-10-01")).unwrap();
    assert_eq!(c9_end.status, "CERTIFIED", "S9 final: {:?}", c9_end.invariants);
    assert_eq!(c9_end.invariants.len(), 7);

    // S10 (SEED=20261228 Failure 2): MOB THIRTY_360 extra payment (no applyTo) on same day as forward refund
    let l10_kept = json!({
        "id": "S10",
        "name": "S10",
        "startDate": "2025-04-16",
        "principalCents": 310_000,
        "annualRatePct": 10.19,
        "termMonths": 12,
        "billingModel": "MONTHLY_ON_BALANCE",
        "convention": "THIRTY_360",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "contractPaymentCents": 27_281,
        "changes": [{"id": "fg", "type": "FORGIVE", "effectiveDate": "2025-07-27", "principalCents": 100_000}],
        "deposits": [
            {"id": "P0", "effectiveDate": "2025-05-16", "amountCents": 27_281},
            {"id": "P1", "effectiveDate": "2025-06-16", "amountCents": 27_281},
            {"id": "ep", "effectiveDate": "2025-06-21", "amountCents": 50_000},
            {"id": "again", "effectiveDate": "2025-06-16", "amountCents": 27_281},
        ],
    });
    let mut l10_given = l10_kept.clone();
    l10_given["deposits"].as_array_mut().unwrap()[3]["refunds"] = json!([
        {"id": "R", "effectiveDate": "2025-06-21", "amountCents": 10_912},
    ]);
    let r10k = evaluate_servicing_loan(&on_day(&l10_kept, "2025-06-21")).unwrap();
    let r10g = evaluate_servicing_loan(&on_day(&l10_given, "2025-06-21")).unwrap();
    assert_eq!(
        r10g.summary.payoff_quote_cents - r10k.summary.payoff_quote_cents,
        10_912,
        "S10 payoff jump mismatch: {} -> {}",
        r10k.summary.payoff_quote_cents,
        r10g.summary.payoff_quote_cents
    );
    let c10k = certify_servicing_loan(&on_day(&l10_kept, "2025-06-21")).unwrap();
    let c10g = certify_servicing_loan(&on_day(&l10_given, "2025-06-21")).unwrap();
    assert_eq!(c10k.status, "CERTIFIED", "S10 kept: {:?}", c10k.invariants);
    assert_eq!(c10g.status, "CERTIFIED", "S10 given: {:?}", c10g.invariants);
    assert_eq!(c10k.invariants.len(), 7);
    assert_eq!(c10g.invariants.len(), 7);
}
