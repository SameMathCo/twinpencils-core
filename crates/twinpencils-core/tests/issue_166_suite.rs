//! Regression & invariant suite for Issue #166:
//! 1. Additive anchored THIRTY_360_US within loan timelines so payments on the 31st never add a
//!    phantom extra day of interest.
//! 2. Period-1 start-date rule (Caveat #1): start May 31 / firstDueDate Jul 15, start May 15 /
//!    firstDueDate Jun 30, Weekly/BiWeekly THIRTY_360_US without Feb-EOM stretch (#87).
//! 3. AccrualStretchLine.days & DsiStep.days_elapsed parity (Caveat #2): May 31 -> Jun 10 reports 9 days.
//! 4. Standalone 2-date calculatePayoffQuote / compareCalendars remain unchanged (#54).
//! 5. Tamper killer proves `certify_servicing_loan` rejects stale unanchored line.days.

use serde_json::{json, Value};
use twinpencils_core::calendar::{calculate_payoff_quote, DayCountConvention};
use twinpencils_core::date::Ymd;
use twinpencils_core::dsi::{replay_dsi_loan, DsiInput, DsiReceipt};
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{evaluate_servicing_loan, ServicingLoanInput};

fn loan(snapshot: &str, deposits: &[Value], more: Value) -> ServicingLoanInput {
    let mut v = json!({
        "id": "u30",
        "name": "u30",
        "startDate": "2026-05-15",
        "snapshotDate": snapshot,
        "principalCents": 1_000_000,
        "annualRateBps": 1200,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": "DAILY_SIMPLE_INTEREST",
        "convention": "THIRTY_360_US",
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

fn paid(day: &str, cents: i64) -> Value {
    json!({"id": format!("p {day}"), "effectiveDate": day, "amountCents": cents})
}

#[test]
fn issue_166_dollar_paid_on_may_31_lowers_payoff_by_dollar_and_days_match() {
    let without = evaluate_servicing_loan(&loan("2026-06-10", &[], json!({})))
        .unwrap()
        .summary
        .payoff_quote_cents;
    assert_eq!(without, 1_008_333);

    for day in ["2026-05-29", "2026-05-30", "2026-05-31", "2026-06-01"] {
        let input = loan("2026-06-10", &[paid(day, 100)], json!({}));
        let rep = evaluate_servicing_loan(&input).unwrap();
        let diff = (rep.summary.payoff_quote_cents - (without - 100)).abs();
        assert!(diff <= 1, "{day}: payoff={}, expected ~{}", rep.summary.payoff_quote_cents, without - 100);
        if day == "2026-05-31" {
            // Caveat #2: accrualLines[].days MUST be 16 + 9 = 25, never 16 + 10 = 26!
            let days_vec: Vec<i64> = rep.accrual_lines.iter().map(|l| l.days).collect();
            assert_eq!(days_vec, vec![16, 9], "May 15 -> May 31 -> Jun 10 must report [16, 9] days");
            let dsi = replay_dsi_loan(&DsiInput {
                start_date: "2026-05-15".into(),
                principal_cents: 1_000_000,
                annual_rate_bps: 1200,
                convention: DayCountConvention::Thirty360Us,
                rounding_mode: RoundingMode::RoundHalfUp,
                as_of: Some("2026-06-10".into()),
                payments: vec![DsiReceipt {
                    id: "p1".into(),
                    date: "2026-05-31".into(),
                    amount_cents: 100,
                    ..Default::default()
                }],
                ..Default::default()
            })
            .unwrap();
            assert_eq!(dsi.steps[0].days_elapsed, 16);
            assert_eq!(dsi.payoff_as_of_cents, rep.summary.payoff_quote_cents);
        }
        assert_eq!(certify_servicing_loan(&input).unwrap().status, "CERTIFIED");
    }
}

#[test]
fn issue_166_month_may_15_to_june_15_has_30_days_for_every_payment_day() {
    let start = Ymd::new(2026, 5, 15).unwrap();
    for n in 1..=30 {
        let day = start.add_days(n).to_iso();
        let rep = evaluate_servicing_loan(&loan("2026-06-15", &[paid(&day, 100)], json!({}))).unwrap();
        assert!(
            (rep.summary.payoff_quote_cents - 1_009_900).abs() <= 1,
            "{day}: payoff={}",
            rep.summary.payoff_quote_cents
        );
    }
}

#[test]
fn issue_166_seven_payments_on_31st_monotone_between_30th_and_1st() {
    let base_days = [
        "2026-01-31",
        "2026-03-31",
        "2026-05-31",
        "2026-07-31",
        "2026-08-31",
        "2026-10-31",
        "2026-12-31",
    ];
    let owed = |shift: i64| -> i64 {
        let deps: Vec<Value> = base_days
            .iter()
            .map(|d| paid(&Ymd::parse(d).unwrap().add_days(shift).to_iso(), 88_849))
            .collect();
        evaluate_servicing_loan(&loan("2027-01-10", &deps, json!({"startDate": "2026-01-15"})))
            .unwrap()
            .summary
            .payoff_quote_cents
    };
    let on_30 = owed(-1);
    let on_31 = owed(0);
    let on_01 = owed(1);
    assert!(on_31 <= on_01, "31st ({on_31}) > 1st ({on_01})");
    assert!(on_31 >= on_30, "31st ({on_31}) < 30th ({on_30})");
}

#[test]
fn issue_166_keep_no_payment_matches_calculate_payoff_quote_54() {
    for (s, e) in [
        ("2026-06-07", "2026-07-31"),
        ("2026-05-15", "2026-05-31"),
        ("2026-05-30", "2026-07-31"),
        ("2026-01-31", "2026-03-31"),
    ] {
        let serv = evaluate_servicing_loan(&loan(e, &[], json!({"startDate": s})))
            .unwrap()
            .summary
            .accrued_interest_to_snapshot_cents;
        let quote = calculate_payoff_quote(
            1_000_000,
            1200,
            s,
            e,
            DayCountConvention::Thirty360Us,
            RoundingMode::RoundHalfUp,
            0,
        )
        .unwrap()
        .accrued_interest_cents;
        assert_eq!(serv, quote, "start={s}, end={e}");
    }
}

#[test]
fn issue_166_caveat_1_period_1_start_date_and_weekly_biweekly() {
    // 1. start May 31, firstDueDate Jul 15 -> period 1 uses start.day=31 (clamp=true -> 45d = $150.00).
    for (s, fdd, snap) in [
        ("2026-05-31", "2026-07-15", "2026-07-15"),
        ("2026-05-15", "2026-06-30", "2026-06-30"),
        ("2026-01-31", "2026-03-15", "2026-03-15"),
    ] {
        let input = loan(snap, &[], json!({"startDate": s, "firstDueDate": fdd}));
        let rep = evaluate_servicing_loan(&input).unwrap();
        let quote = calculate_payoff_quote(
            1_000_000,
            1200,
            s,
            snap,
            DayCountConvention::Thirty360Us,
            RoundingMode::RoundHalfUp,
            0,
        )
        .unwrap()
        .accrued_interest_cents;
        assert_eq!(
            rep.summary.accrued_interest_to_snapshot_cents, quote,
            "start={s}, firstDueDate={fdd}"
        );
        assert_eq!(certify_servicing_loan(&input).unwrap().status, "CERTIFIED");
    }

    // A due date on the 31st is the end of the month, day 30 (#201, #210): May 15 -> Jul 31 is 75 days = $250.00, not 76 days.
    let input = loan("2026-07-31", &[], json!({"startDate": "2026-05-15", "firstDueDate": "2026-07-31"}));
    assert_eq!(evaluate_servicing_loan(&input).unwrap().summary.accrued_interest_to_snapshot_cents, 25_000);
    assert_eq!(certify_servicing_loan(&input).unwrap().status, "CERTIFIED");

    // 2. Weekly & BiWeekly THIRTY_360_US: no Feb-EOM stretch (#87) and additive on the 31st.
    for freq in ["WEEKLY", "BI_WEEKLY"] {
        let base_wk = loan(
            "2026-06-10",
            &[],
            json!({"paymentFrequency": freq, "termMonths": 26}),
        );
        let p_base = evaluate_servicing_loan(&base_wk).unwrap().summary.payoff_quote_cents;
        let with_31 = loan(
            "2026-06-10",
            &[paid("2026-05-31", 100)],
            json!({"paymentFrequency": freq, "termMonths": 26}),
        );
        let rep_31 = evaluate_servicing_loan(&with_31).unwrap();
        assert!(
            (rep_31.summary.payoff_quote_cents - (p_base - 100)).abs() <= 1,
            "{freq}: payoff drop wrong on May 31"
        );
        assert_eq!(certify_servicing_loan(&with_31).unwrap().status, "CERTIFIED");

        // Feb 28 check: 1 day (31667 - 31333 = $3.34), NOT 3 days ($10.00)!
        let feb27 = loan(
            "2026-02-27",
            &[],
            json!({"startDate": "2025-11-23", "paymentFrequency": freq, "termMonths": 26}),
        );
        let feb28 = loan(
            "2026-02-28",
            &[],
            json!({"startDate": "2025-11-23", "paymentFrequency": freq, "termMonths": 26}),
        );
        let a27 = evaluate_servicing_loan(&feb27).unwrap().summary.accrued_interest_to_snapshot_cents;
        let a28 = evaluate_servicing_loan(&feb28).unwrap().summary.accrued_interest_to_snapshot_cents;
        assert_eq!(a28 - a27, 334, "{freq}: Feb 28 should accrue 1 day ($3.34, not 3 days $10.00)");
    }
}

#[test]
fn issue_166_2000_loan_dollar_payment_sweep() {
    let mut seed: u64 = 7;
    let mut pick = |n: u64| -> i64 {
        seed = (seed.wrapping_mul(48_271)) % 2_147_483_647;
        (seed % n) as i64
    };
    let origin = Ymd::new(2024, 1, 1).unwrap();
    for i in 0..2_000 {
        let start = origin.add_days(pick(700));
        let len = 20 + pick(330);
        let pay_d = start.add_days(1 + pick((len - 1) as u64));
        let snap = start.add_days(len);
        let rate = 3 + pick(22);
        let prin = (1_000 + pick(29_000)) * 100;
        let in_no = loan(
            &snap.to_iso(),
            &[],
            json!({
                "startDate": start.to_iso(),
                "principalCents": prin,
                "annualRateBps": rate * 100,
                "annualRatePct": rate as f64,
            }),
        );
        let mut in_yes = in_no.clone();
        in_yes.deposits = serde_json::from_value(json!([paid(&pay_d.to_iso(), 100)])).unwrap();
        let lower = evaluate_servicing_loan(&in_no).unwrap().summary.payoff_quote_cents
            - evaluate_servicing_loan(&in_yes).unwrap().summary.payoff_quote_cents;
        assert!(
            lower >= 99 && lower <= 102 + rate,
            "case {i}: start={start}, paid={pay_d}, snap={snap}: lower={lower}c"
        );
    }
}

#[test]
fn issue_166_tamper_killer_catches_wrong_accrual_line_days() {
    let input = loan("2026-06-10", &[paid("2026-05-31", 100)], json!({}));
    let mut rep = evaluate_servicing_loan(&input).unwrap();
    assert_eq!(
        verify_servicing_report_invariants(&input, &rep)
            .unwrap()
            .status,
        "CERTIFIED"
    );
    // Corrupt May 31 -> Jun 10 line.days from 9 back to 10 (the #166 Caveat #2 display mismatch).
    rep.accrual_lines[1].days = 10;
    let cert = verify_servicing_report_invariants(&input, &rep).unwrap();
    assert_eq!(cert.status, "INVARIANT_FAILED", "verifier must reject unanchored accrualLines[].days=10");
}

#[test]
fn issue_166_jan31_start_without_due_day_uses_31st_anchor_in_verifier() {
    // When startDate is 2025-01-31 with neither dueDay nor firstDueDate, bill #1 falls on Feb 28;
    // the verifier's daily sanity check must still anchor to 31 (not clamped 28).
    let input = loan(
        "2025-05-05",
        &[],
        json!({
            "startDate": "2025-01-31",
            "principalCents": 2_000_000,
            "annualRateBps": 2400,
            "annualRatePct": 24.0,
            "termMonths": 12,
        }),
    );
    let cert = certify_servicing_loan(&input).unwrap();
    assert_eq!(cert.status, "CERTIFIED", "{:?}", cert.invariants);
}
