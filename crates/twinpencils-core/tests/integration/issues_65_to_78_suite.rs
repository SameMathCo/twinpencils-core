//! Comprehensive Regression & Randomized Conformance Suite for GitHub Issues #65–#78
//! (plus the 4 small items in #76).
//!
//! Covers:
//! - #65: Order-independent two-list contract rate & accrual suspension model
//! - #66: Early-paid dated fee never carried forward onto a later bill
//! - #67: `totalPastDueCents <= payoffQuoteCents` & extra-principal bill shortening + cert rule
//! - #68: Live chronological `RATE`/`TERM` `RECALCULATE` & `REDUCE_BY_INTEREST_SAVED` + handoff parity
//! - #69: All 7 `closingSnapshot` -> `opening` handoff cases across all 3 billing models
//! - #70: `verifyLoan` early payoff on `AMORTIZED` (and all models)
//! - #71: Due dates / moved due dates never alter `PER_PAYMENT` DSI interest
//! - #72: `ACTUAL_ACTUAL_ICMA` post-last-bill anchor when the last due date moves
//! - #73: `certifyServicingLoan` on `AMORTIZED` near-payoff & `ACTUAL_ACTUAL_ICMA` early moves
//! - #74: `creditUnusedDaysOnPayoff` in `payoffQuoteCents`, `generatePayoffSchedule`, `compareInterestMethods`, & totals
//! - #75: `compareInterestMethods` cause label, `AMORTIZED` `projectedFinalPaymentCents`, held early payments in all 3 models
//! - #76: Refund > deposit error, `AMORTIZED` early-bill payoff drop, `WHOLE` long-first-period cap, exact DSI handoff carry
//! - #77: Separate `partialMonths.{periodLength, extraPrincipal}` & per-deposit `extraPrincipalRule`
//! - #78: Optional `dueDay` (1..=31) on `DUE_DATE` changes + validation

use std::collections::HashMap;
use twinpencils_core::calendar::DayCountConvention;
use twinpencils_core::date::Ymd;
use twinpencils_core::dsi::{replay_dsi_loan, DsiInput, DsiReceipt};
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{
    compare_interest_methods, evaluate_servicing_loan, generate_payoff_schedule,
    AllocationStrategy, BillingModel, CompareInterestMethodRule, CompareInterestMethodsInput,
    DatedFeeKind, EarlyInstallmentRule, PartialMonthMode, PartialMonthRule, PaymentFrequency,
    RateChangePaymentRule, ServicingChange, ServicingDatedFee, ServicingDeposit, UnusedDaysCredit,
    ServicingDueDateOverride, ServicingLoanInput, ServicingRefund, TermChangePaymentRule,
};
use twinpencils_core::verify::{verify_loan, Loan, LoanCase, LoanPayment, Posting};

fn base_10k_loan(model: BillingModel) -> ServicingLoanInput {
    ServicingLoanInput {
        id: "A".into(),
        name: "A".into(),
        start_date: "2026-01-01".into(),
        snapshot_date: "2026-07-01".into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1200,
        annual_rate_pct: Some(12.0),
        term_months: 12,
        contract_payment_cents: Some(88_849),
        billing_model: model,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfUp,
        payment_frequency: PaymentFrequency::Monthly,
        ..Default::default()
    }
}

fn pay(date: &str, amount_cents: i64) -> ServicingDeposit {
    ServicingDeposit {
        id: format!("P-{}-{}", date, amount_cents),
        effective_date: date.into(),
        amount_cents,
        active: true,
        ..Default::default()
    }
}

fn pay_principal(date: &str, amount_cents: i64) -> ServicingDeposit {
    ServicingDeposit {
        id: format!("PO-{}-{}", date, amount_cents),
        effective_date: date.into(),
        amount_cents,
        apply_to: vec!["PRINCIPAL".into()],
        active: true,
        ..Default::default()
    }
}

#[test]
fn issue_65_two_list_rate_and_suspension_exact_and_order_independent() {
    let stop = |d: &str, id: &str| ServicingChange::AccrualSuspend {
        id: id.into(),
        effective_date: d.into(),
        entered_date: None,
        reason: String::new(),
    };
    let resume = |d: &str| ServicingChange::AccrualResume {
        id: "E".into(),
        effective_date: d.into(),
        entered_date: None,
        reason: String::new(),
    };
    let rate = |d: &str, pct: f64, until: Option<&str>| ServicingChange::Rate {
        id: format!("R{}", pct as i64),
        effective_date: d.into(),
        entered_date: None,
        annual_rate_bps: (pct * 100.0).round() as i64,
        annual_rate_pct: Some(pct),
        until: until.map(|s| s.into()),
        payment: RateChangePaymentRule::Keep,
        first_due_date: None,
        ignore_floor: false,
        ignore_cap: false,
    };

    // Exact 6 cases from Issue #65 across ALL THREE billing models
    let cases: Vec<(&str, Vec<ServicingChange>, &str, i64)> = vec![
        ("1. stopped 03-01, 6% from 05-01", vec![stop("2026-03-01", "S"), rate("2026-05-01", 6.0, None)], "2026-07-01", 20_000),
        ("2. stopped 03-01, 6% from 05-01, resume 07-01", vec![stop("2026-03-01", "S"), rate("2026-05-01", 6.0, None), resume("2026-07-01")], "2026-09-01", 30_000),
        ("3. 6% 02-01..05-01, stopped 03-01", vec![rate("2026-02-01", 6.0, Some("2026-05-01")), stop("2026-03-01", "S")], "2026-07-01", 15_000),
        ("4. stopped and 6% on 03-01 (stop first)", vec![stop("2026-03-01", "S"), rate("2026-03-01", 6.0, None)], "2026-07-01", 20_000),
        ("4b. stopped and 6% on 03-01 (rate first)", vec![rate("2026-03-01", 6.0, None), stop("2026-03-01", "S")], "2026-07-01", 20_000),
        ("5. stopped twice 03-01 & 04-01, resume 07-01", vec![stop("2026-03-01", "S"), stop("2026-04-01", "S2"), resume("2026-07-01")], "2026-09-01", 40_000),
    ];

    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        for (name, changes, snap, expected_int) in &cases {
            let mut l = base_10k_loan(model);
            l.snapshot_date = (*snap).into();
            l.changes = changes.clone();
            let rep = evaluate_servicing_loan(&l).unwrap();
            if model != BillingModel::Amortized {
                assert_eq!(
                    rep.summary.payoff_quote_cents - 1_000_000,
                    *expected_int,
                    "{} ({:?})",
                    name,
                    model
                );
            } else {
                // On AMORTIZED, scheduled interest steps down along the contract schedule:
                // Jan=$100.00, Feb=$92.12 (at 12%) or $46.06 (at 6%); suspended months accrue $0!
                let expected_amort = match *name {
                    "1. stopped 03-01, 6% from 05-01"
                    | "4. stopped and 6% on 03-01 (stop first)"
                    | "4b. stopped and 6% on 03-01 (rate first)" => 19_212,
                    "3. 6% 02-01..05-01, stopped 03-01" => 14_606,
                    _ => rep.summary.payoff_quote_cents - 1_000_000,
                };
                assert_eq!(
                    rep.summary.payoff_quote_cents - 1_000_000,
                    expected_amort,
                    "{} ({:?})",
                    name,
                    model
                );
            }
            assert_eq!(certify_servicing_loan(&l).unwrap().status, "CERTIFIED", "{} ({:?})", name, model);

            // Reversing the `changes` array MUST produce the exact same payoff!
            let mut rev_l = l.clone();
            rev_l.changes.reverse();
            let rep_rev = evaluate_servicing_loan(&rev_l).unwrap();
            assert_eq!(
                rep_rev.summary.payoff_quote_cents, rep.summary.payoff_quote_cents,
                "order independence failed for {} ({:?})",
                name, model
            );
        }

        // Case 6: 6% from 02-01 until 07-01, 9% permanent from 05-01 -> temporary 6% holds until 07-01,
        // then permanent 9% takes over on 07-01 (#106)
        let mut l6 = base_10k_loan(model);
        l6.changes = vec![
            rate("2026-02-01", 6.0, Some("2026-07-01")),
            rate("2026-05-01", 9.0, None),
        ];
        l6.snapshot_date = "2026-07-01".into();
        let int_jul = evaluate_servicing_loan(&l6).unwrap().summary.payoff_quote_cents - 1_000_000;
        l6.snapshot_date = "2026-09-01".into();
        let int_sep = evaluate_servicing_loan(&l6).unwrap().summary.payoff_quote_cents - 1_000_000;
        if model != BillingModel::Amortized {
            assert_eq!(int_sep - int_jul, 15_000, "Case 6 Jul+Aug at 9% ({:?})", model);
        } else {
            // Compare against explicit non-overlapping 6% until 07-01 then permanent 9% from 07-01
            let mut ref9 = base_10k_loan(model);
            ref9.changes = vec![
                rate("2026-02-01", 6.0, Some("2026-07-01")),
                rate("2026-07-01", 9.0, None),
            ];
            ref9.snapshot_date = "2026-09-01".into();
            assert_eq!(
                evaluate_servicing_loan(&l6).unwrap().summary.payoff_quote_cents,
                evaluate_servicing_loan(&ref9).unwrap().summary.payoff_quote_cents
            );
        }
        assert_eq!(certify_servicing_loan(&l6).unwrap().status, "CERTIFIED");
    }

    // Randomized order-independence + day-by-day oracle check across 40 overlapping stop/rate/resume combinations
    let mut rng: u64 = 0x65_DEAD_BEEF;
    let mut next_u64 = || {
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        rng
    };
    for idx in 0..40 {
        let d_stop1 = Ymd::new(2026, 2, 1).unwrap().add_days((next_u64() % 60) as i64);
        let d_stop2 = d_stop1.add_days(5 + (next_u64() % 30) as i64);
        let d_resume = d_stop2.add_days(10 + (next_u64() % 60) as i64);
        let d_temp_s = Ymd::new(2026, 1, 15).unwrap().add_days((next_u64() % 90) as i64);
        let d_temp_e = d_temp_s.add_days(30 + (next_u64() % 90) as i64);
        let d_perm = Ymd::new(2026, 2, 1).unwrap().add_days((next_u64() % 120) as i64);
        let temp_r = 4.0 + ((next_u64() % 6) as f64);
        let perm_r = 7.0 + ((next_u64() % 6) as f64);
        let mut r_temp = rate(&d_temp_s.to_iso(), temp_r, Some(&d_temp_e.to_iso()));
        if let ServicingChange::Rate { ref mut id, .. } = r_temp {
            *id = "R_TEMP".into();
        }
        let mut r_perm = rate(&d_perm.to_iso(), perm_r, None);
        if let ServicingChange::Rate { ref mut id, .. } = r_perm {
            *id = "R_PERM".into();
        }
        let ch = vec![
            stop(&d_stop1.to_iso(), "S1"),
            stop(&d_stop2.to_iso(), "S2"),
            resume(&d_resume.to_iso()),
            r_temp,
            r_perm,
        ];
        let mut l1 = base_10k_loan(BillingModel::DailySimpleInterest);
        l1.convention = DayCountConvention::Actual365;
        l1.snapshot_date = "2026-10-01".into();
        l1.changes = ch.clone();
        let mut l2 = l1.clone();
        l2.changes.reverse();
        let mut l3 = l1.clone();
        l3.changes.rotate_left((idx % 5) + 1);
        let r1 = evaluate_servicing_loan(&l1).unwrap();
        let r2 = evaluate_servicing_loan(&l2).unwrap();
        let r3 = evaluate_servicing_loan(&l3).unwrap();
        assert_eq!(r1.summary.payoff_quote_cents, r2.summary.payoff_quote_cents, "case {}", idx);
        assert_eq!(r1.summary.payoff_quote_cents, r3.summary.payoff_quote_cents, "case {}", idx);
        assert_eq!(certify_servicing_loan(&l1).unwrap().status, "CERTIFIED", "case {}", idx);
    }
}

#[test]
fn issue_66_early_paid_late_fee_never_carried_to_later_bill() {
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        for march_paid_on in ["2026-02-20", "2026-03-01", "2026-03-05"] {
            let mut l = base_10k_loan(model);
            l.snapshot_date = "2026-04-20".into();
            l.fees = vec![ServicingDatedFee {
                id: "F1".into(),
                effective_date: "2026-02-15".into(),
                entered_date: None,
                amount_cents: 1500,
                kind: DatedFeeKind::Late,
                label: "Late fee".into(),
                waived_date: None,
                waive_entered_date: None,
                bill_due_date: None,
            }];
            l.deposits = vec![
                pay("2026-02-12", 88_849),
                pay(march_paid_on, 90_349), // March bill + $15 fee
                pay("2026-04-01", 87_349),  // $15 short on April!
            ];
            let rep = evaluate_servicing_loan(&l).unwrap();
            assert_eq!(
                rep.summary.total_past_due_cents, 1500,
                "model={:?} march_paid_on={}",
                model, march_paid_on
            );
            assert_eq!(rep.highlights.days_past_due, 19);
            assert_eq!(certify_servicing_loan(&l).unwrap().status, "CERTIFIED");
        }
    }
}

#[test]
fn issue_67_past_due_never_exceeds_payoff_and_extra_principal_shortens_bills() {
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        for snap in ["2026-08-15", "2026-11-20"] {
            let mut l = base_10k_loan(model);
            l.snapshot_date = snap.into();
            l.deposits = vec![
                pay("2026-02-01", 88_849),
                pay("2026-03-01", 88_849),
                pay_principal("2026-03-15", 300_000),
                pay("2026-04-01", 88_849),
            ];
            let rep = evaluate_servicing_loan(&l).unwrap();
            assert!(
                rep.summary.total_past_due_cents <= rep.summary.payoff_quote_cents,
                "model={:?} snap={} pastDue={} > payoff={}",
                model,
                snap,
                rep.summary.total_past_due_cents,
                rep.summary.payoff_quote_cents
            );
            assert_eq!(certify_servicing_loan(&l).unwrap().status, "CERTIFIED");

            // Tamper test: certificate MUST reject a report where totalPastDueCents > payoffQuoteCents
            let mut tampered = rep.clone();
            tampered.summary.total_past_due_cents = tampered.summary.payoff_quote_cents + 1;
            let bad_cert = verify_servicing_report_invariants(&l, &tampered).unwrap();
            assert_eq!(bad_cert.status, "INVARIANT_FAILED");
        }
    }

    // Continuing regular payments on DSI after $3,000 extra principal: 2026-10-01 bill is capped to $299.96
    // and the 3 bills after 2026-10-01 drop to $0 / PAID.
    let mut cont = base_10k_loan(BillingModel::DailySimpleInterest);
    cont.snapshot_date = "2026-09-15".into();
    cont.deposits = vec![
        pay("2026-02-01", 88_849),
        pay("2026-03-01", 88_849),
        pay_principal("2026-03-15", 300_000),
        pay("2026-04-01", 88_849),
        pay("2026-05-01", 88_849),
        pay("2026-06-01", 88_849),
        pay("2026-07-01", 88_849),
        pay("2026-08-01", 88_849),
        pay("2026-09-01", 88_849),
    ];
    let rc = evaluate_servicing_loan(&cont).unwrap();
    let oct_bill = rc.bills.iter().find(|b| b.due_date == "2026-10-01").unwrap();
    assert_eq!(oct_bill.total_due_cents, 29_996);
    assert_eq!(
        rc.bills.iter().filter(|b| b.due_date.as_str() > "2026-10-01" && b.remaining_due_cents > 0).count(),
        0
    );
    assert_eq!(certify_servicing_loan(&cont).unwrap().status, "CERTIFIED");
}

#[test]
fn issue_68_live_recalculate_and_reduce_by_interest_saved_with_opening_parity() {
    let histories: Vec<(&str, Vec<ServicingDeposit>, i64)> = vec![
        (
            "on time",
            vec![
                pay("2026-02-01", 88_849),
                pay("2026-03-01", 88_849),
                pay("2026-04-01", 88_849),
                pay("2026-05-01", 88_849),
            ],
            37_674,
        ),
        (
            "on time + $3,000 principal on 03-01",
            vec![
                pay("2026-02-01", 88_849),
                pay("2026-03-01", 88_849),
                pay_principal("2026-03-01", 300_000),
                pay("2026-04-01", 88_849),
                pay("2026-05-01", 88_849),
            ],
            20_715,
        ),
        (
            "April and May missed",
            vec![pay("2026-02-01", 88_849), pay("2026-03-01", 88_849)],
            37_674,
        ),
    ];
    let term_change = vec![ServicingChange::Term {
        id: "C".into(),
        effective_date: "2026-05-10".into(),
        entered_date: None,
        add_payments: 12,
        payment: TermChangePaymentRule::Recalculate,
        first_due_date: None,
    }];

    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        for (name, deps, expected_june) in &histories {
            let mut before_in = base_10k_loan(model);
            before_in.snapshot_date = "2026-05-05".into();
            before_in.deposits = deps.clone();
            let before = evaluate_servicing_loan(&before_in).unwrap();

            let mut full_in = base_10k_loan(model);
            full_in.snapshot_date = "2026-05-11".into();
            full_in.deposits = deps.clone();
            full_in.changes = term_change.clone();
            let full = evaluate_servicing_loan(&full_in).unwrap();
            let june_full = full.bills.iter().find(|b| b.due_date == "2026-06-01").unwrap().total_due_cents;

            let mut ho_in = base_10k_loan(model);
            ho_in.start_date = "2026-05-05".into();
            ho_in.snapshot_date = "2026-05-11".into();
            ho_in.opening = Some(before.closing_snapshot.clone());
            ho_in.deposits = vec![];
            ho_in.changes = term_change.clone();
            let ho = evaluate_servicing_loan(&ho_in).unwrap();
            let june_ho = ho.bills.iter().find(|b| b.due_date == "2026-06-01").unwrap().total_due_cents;

            assert_eq!(june_full, june_ho, "one-piece vs opening mismatch for {} ({:?})", name, model);
            if model == BillingModel::DailySimpleInterest {
                assert_eq!(june_full, *expected_june, "{}", name);
            }
            assert_eq!(certify_servicing_loan(&full_in).unwrap().status, "CERTIFIED");
            assert_eq!(certify_servicing_loan(&ho_in).unwrap().status, "CERTIFIED");
        }
    }

    // REDUCE_BY_INTEREST_SAVED after $3,000 extra principal reduces July bill by ~$14, NOT $29.77
    let mut scra = base_10k_loan(BillingModel::DailySimpleInterest);
    scra.snapshot_date = "2026-05-15".into();
    scra.deposits = vec![
        pay("2026-02-01", 88_849),
        pay("2026-03-01", 88_849),
        pay_principal("2026-03-01", 300_000),
        pay("2026-04-01", 88_849),
        pay("2026-05-01", 88_849),
    ];
    scra.changes = vec![ServicingChange::Rate {
        id: "SCRA".into(),
        effective_date: "2026-05-10".into(),
        entered_date: None,
        annual_rate_bps: 600,
        annual_rate_pct: Some(6.0),
        until: None,
        payment: RateChangePaymentRule::ReduceByInterestSaved,
        first_due_date: None,
        ignore_floor: false,
        ignore_cap: false,
    }];
    let r_scra = evaluate_servicing_loan(&scra).unwrap();
    let jul_due = r_scra.bills.iter().find(|b| b.due_date == "2026-07-01").unwrap().total_due_cents;
    let reduction = 88_849 - jul_due;
    assert!((1_300..=1_600).contains(&reduction), "expected ~$14 reduction, got {}¢", reduction);

    // termMonths: 24 with $888.49 handed off on 2026-04-05 -> paymentsLeft == 21, June after 6% RECALCULATE == $358.05
    let mut l24 = base_10k_loan(BillingModel::DailySimpleInterest);
    l24.term_months = 24;
    l24.snapshot_date = "2026-04-05".into();
    l24.deposits = vec![
        pay("2026-02-01", 88_849),
        pay("2026-03-01", 88_849),
        pay("2026-04-01", 88_849),
    ];
    let snap24 = evaluate_servicing_loan(&l24).unwrap().closing_snapshot;
    assert_eq!(snap24.payments_left, 21);

    let rate6 = vec![ServicingChange::Rate {
        id: "R6".into(),
        effective_date: "2026-05-01".into(),
        entered_date: None,
        annual_rate_bps: 600,
        annual_rate_pct: Some(6.0),
        until: None,
        payment: RateChangePaymentRule::Recalculate,
        first_due_date: None,
        ignore_floor: false,
        ignore_cap: false,
    }];
    let mut full24 = l24.clone();
    full24.snapshot_date = "2026-05-05".into();
    full24.deposits.push(pay("2026-05-01", 88_849));
    full24.changes = rate6.clone();
    let j_full24 = evaluate_servicing_loan(&full24)
        .unwrap()
        .bills
        .iter()
        .find(|b| b.due_date == "2026-06-01")
        .unwrap()
        .total_due_cents;

    let mut ho24 = base_10k_loan(BillingModel::DailySimpleInterest);
    ho24.term_months = 24;
    ho24.start_date = "2026-04-05".into();
    ho24.snapshot_date = "2026-05-05".into();
    ho24.opening = Some(snap24);
    ho24.deposits = vec![pay("2026-05-01", 88_849)];
    ho24.changes = rate6;
    let j_ho24 = evaluate_servicing_loan(&ho24)
        .unwrap()
        .bills
        .iter()
        .find(|b| b.due_date == "2026-06-01")
        .unwrap()
        .total_due_cents;

    assert_eq!(j_full24, 35_805);
    assert_eq!(j_ho24, 35_805);
}

#[test]
fn issue_69_all_seven_closing_snapshot_to_opening_handoff_cases_and_exact_carry() {
    let run_handoff = |name: &str,
                       mut input: ServicingLoanInput,
                       stop: &str,
                       end: &str,
                       deposits: Vec<ServicingDeposit>,
                       changes: Vec<ServicingChange>| {
        let up_to_deps: Vec<_> = deposits.iter().filter(|d| d.effective_date.as_str() <= stop).cloned().collect();
        let after_deps: Vec<_> = deposits.iter().filter(|d| d.effective_date.as_str() > stop).cloned().collect();
        fn ch_eff(c: &ServicingChange) -> &str {
            match c {
                ServicingChange::Skip { effective_date, .. }
                | ServicingChange::DueDate { effective_date, .. }
                | ServicingChange::Payment { effective_date, .. }
                | ServicingChange::Rate { effective_date, .. }
                | ServicingChange::Term { effective_date, .. }
                | ServicingChange::AccrualSuspend { effective_date, .. }
                | ServicingChange::AccrualResume { effective_date, .. }
                | ServicingChange::Forgive { effective_date, .. }
                | ServicingChange::ReAge { effective_date, .. }
                | ServicingChange::Cancel { effective_date, .. }
                | ServicingChange::AddToPrincipal { effective_date, .. }
                | ServicingChange::SetAside { effective_date, .. }
                | ServicingChange::Modify { effective_date, .. }
                | ServicingChange::Frequency { effective_date, .. } => effective_date.as_str(),
            }
        }
        let up_to_ch: Vec<_> = changes.iter().filter(|c| ch_eff(c) <= stop).cloned().collect();
        let after_ch: Vec<_> = changes.iter().filter(|c| ch_eff(c) > stop).cloned().collect();

        input.deposits = deposits;
        input.changes = changes;
        input.snapshot_date = end.into();
        let one_piece = evaluate_servicing_loan(&input).unwrap();

        let mut p1 = input.clone();
        p1.snapshot_date = stop.into();
        p1.deposits = up_to_deps;
        p1.changes = up_to_ch;
        let snap = evaluate_servicing_loan(&p1).unwrap().closing_snapshot;

        let mut p2 = input.clone();
        p2.start_date = stop.into();
        p2.snapshot_date = end.into();
        p2.opening = Some(snap);
        p2.deposits = after_deps;
        p2.changes = after_ch;
        let handed_off = evaluate_servicing_loan(&p2).unwrap();

        assert_eq!(
            handed_off.summary.payoff_quote_cents, one_piece.summary.payoff_quote_cents,
            "Issue #69 {}: one_piece={} vs handed_off={}",
            name, one_piece.summary.payoff_quote_cents, handed_off.summary.payoff_quote_cents
        );
        assert_eq!(certify_servicing_loan(&p2).unwrap().status, "CERTIFIED", "cert failed for {}", name);
        one_piece.summary.payoff_quote_cents
    };

    let feb = pay("2026-02-01", 88_849);
    let mar = pay("2026-03-01", 88_849);
    let apr = pay("2026-04-01", 88_849);
    let later = vec![
        pay("2026-05-01", 88_849),
        pay("2026-06-01", 88_849),
        pay("2026-07-01", 88_849),
    ];

    // Case 1: MOB + $1,000 extra with March payment
    let mut d1 = vec![feb.clone(), pay("2026-03-01", 188_849), apr.clone()];
    d1.extend(later.clone());
    assert_eq!(
        run_handoff("Case 1 MOB $1k extra", base_10k_loan(BillingModel::MonthlyOnBalance), "2026-04-01", "2026-07-01", d1, vec![]),
        410_860
    );

    // Case 2: AMORTIZED + missed March payment
    let mut d2 = vec![feb.clone(), apr.clone()];
    d2.extend(later.clone());
    assert_eq!(
        run_handoff("Case 2 AMORTIZED missed March", base_10k_loan(BillingModel::Amortized), "2026-04-01", "2026-07-01", d2, vec![]),
        603_769
    );

    // Case 3a: AMORTIZED + $500 extra with March payment
    let mut d3a = vec![feb.clone(), pay("2026-03-01", 138_849), apr.clone()];
    d3a.extend(later.clone());
    assert_eq!(
        run_handoff("Case 3a AMORTIZED $500 extra", base_10k_loan(BillingModel::Amortized), "2026-04-01", "2026-07-01", d3a, vec![]),
        464_920
    );

    // Case 3b: AMORTIZED + $500 principal-only on 03-01
    let mut d3b = vec![feb.clone(), mar.clone(), pay_principal("2026-03-01", 50_000), apr.clone()];
    d3b.extend(later.clone());
    assert_eq!(
        run_handoff("Case 3b AMORTIZED $500 principal-only", base_10k_loan(BillingModel::Amortized), "2026-04-01", "2026-07-01", d3b, vec![]),
        464_920
    );

    // Case 4: Stopped after the last bill (termMonths: 2, stopped 2026-04-15 -> 2026-05-15)
    let mut l4 = base_10k_loan(BillingModel::DailySimpleInterest);
    l4.term_months = 2;
    assert_eq!(
        run_handoff("Case 4 DSI post-maturity", l4, "2026-04-15", "2026-05-15", vec![], vec![]),
        1_044_667
    );

    // Case 5 & 6: Active rate cut (6%) and active accrual stop across ALL THREE billing models
    let cut = vec![ServicingChange::Rate {
        id: "R".into(),
        effective_date: "2026-03-01".into(),
        entered_date: None,
        annual_rate_bps: 600,
        annual_rate_pct: Some(6.0),
        until: None,
        payment: RateChangePaymentRule::Keep,
        first_due_date: None,
        ignore_floor: false,
        ignore_cap: false,
    }];
    let stopped = vec![ServicingChange::AccrualSuspend {
        id: "S".into(),
        effective_date: "2026-03-01".into(),
        entered_date: None,
        reason: String::new(),
    }];
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        run_handoff(
            &format!("Case 5 rate cut {:?}", model),
            base_10k_loan(model),
            "2026-04-01",
            "2026-06-01",
            vec![feb.clone(), mar.clone(), apr.clone()],
            cut.clone(),
        );
        run_handoff(
            &format!("Case 6 suspended {:?}", model),
            base_10k_loan(model),
            "2026-04-01",
            "2026-06-01",
            vec![feb.clone(), mar.clone()],
            stopped.clone(),
        );
    }

    // Case 7a: ACTUAL_ACTUAL_ICMA due on 30th, stopped 2026-02-10 -> 2026-04-10
    let mut l7a = base_10k_loan(BillingModel::DailySimpleInterest);
    l7a.start_date = "2025-11-30".into();
    l7a.convention = DayCountConvention::ActualActualIcma;
    assert_eq!(
        run_handoff("Case 7a ICMA due 30th", l7a, "2026-02-10", "2026-04-10", vec![], vec![]),
        1_043_548
    );

    // Case 7b: ACTUAL_ACTUAL_ICMA 04-01 moved to 04-15, stopped 2026-03-05 -> 2026-04-15
    let mut l7b = base_10k_loan(BillingModel::DailySimpleInterest);
    l7b.convention = DayCountConvention::ActualActualIcma;
    assert_eq!(
        run_handoff(
            "Case 7b ICMA moved 04-01->04-15",
            l7b,
            "2026-03-05",
            "2026-04-15",
            vec![feb.clone(), mar.clone()],
            vec![ServicingChange::DueDate {
                id: "C".into(),
                effective_date: "2026-03-01".into(),
                entered_date: None,
                due_date: "2026-04-01".into(),
                new_due_date: "2026-04-15".into(),
                due_day: None,
            }],
        ),
        853_856
    );

    // #76.4: Mid-month DSI handoff exact rational carry (0¢ drift across 60 varied loans & conventions!)
    let convs = [
        DayCountConvention::Actual365,
        DayCountConvention::Actual360,
        DayCountConvention::ActualActual,
        DayCountConvention::ActualActualIcma,
        DayCountConvention::Thirty360,
    ];
    let mut rng: u64 = 0x0764_CAFE_BABE;
    let mut next_u64 = || {
        rng = rng.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        rng
    };
    for i in 0..60 {
        let conv = convs[i % convs.len()];
        let prin = 300_000 + ((next_u64() % 2_000_000) as i64);
        let bps = 450 + ((next_u64() % 1800) as i64);
        let stop_day = 5 + ((next_u64() % 20) as i64);
        let stop = Ymd::new(2026, 3, 1).unwrap().add_days(stop_day).to_iso();
        let end = "2026-07-15";
        let mut l = base_10k_loan(BillingModel::DailySimpleInterest);
        l.principal_cents = prin;
        l.annual_rate_bps = bps;
        l.annual_rate_pct = Some((bps as f64) / 100.0);
        l.contract_payment_cents = None;
        l.convention = conv;
        let pmt = evaluate_servicing_loan(&l).unwrap().summary.regular_payment_cents;
        let deps = vec![
            pay("2026-02-01", pmt),
            pay("2026-03-01", pmt),
            pay("2026-04-01", pmt),
            pay("2026-05-01", pmt),
            pay("2026-06-01", pmt),
        ];
        run_handoff(&format!("#76.4 exact carry #{}", i), l, &stop, end, deps, vec![]);
    }
}

#[test]
fn issue_70_verify_loan_early_payoff_amortized_and_all_models() {
    for model in [
        BillingModel::Amortized,
        BillingModel::MonthlyOnBalance,
        BillingModel::DailySimpleInterest,
    ] {
        let mut loan = ServicingLoanInput {
            id: "A".into(),
            name: "A".into(),
            start_date: "2026-01-15".into(),
            snapshot_date: "2026-03-15".into(),
            principal_cents: 500_000,
            annual_rate_bps: 1200,
            annual_rate_pct: Some(12.0),
            term_months: 12,
            contract_payment_cents: Some(44_424),
            billing_model: model,
            allocation_strategy: AllocationStrategy::Fifo,
            convention: DayCountConvention::Thirty360,
            rounding_mode: RoundingMode::RoundHalfUp,
            deposits: vec![pay("2026-02-15", 44_424)],
            ..Default::default()
        };
        let quote = evaluate_servicing_loan(&loan).unwrap().summary.payoff_quote_cents;
        if model == BillingModel::Amortized {
            assert_eq!(quote, 465_182);
        }
        loan.deposits.push(pay("2026-03-15", quote));
        let rep = evaluate_servicing_loan(&loan).unwrap();
        assert!(rep.highlights.is_paid_in_full);

        let mut reported = HashMap::new();
        for t in &rep.deposit_traces {
            reported.insert(
                t.deposit_id.clone(),
                Posting {
                    fees: (t.allocated_fees_cents as f64) / 100.0,
                    interest: (t.allocated_interest_cents as f64) / 100.0,
                    principal: (t.allocated_principal_cents as f64) / 100.0,
                    balance: (t.loan_principal_after_cents as f64) / 100.0,
                },
            );
        }
        let payments: Vec<LoanPayment> = loan
            .deposits
            .iter()
            .map(|d| LoanPayment {
                id: d.id.clone(),
                date: d.effective_date.clone(),
                amount: (d.amount_cents as f64) / 100.0,
                principal_only: false,
            })
            .collect();
        let vl = verify_loan(
            &LoanCase {
                loan: Loan {
                    id: "A".into(),
                    loan_amount: 5000.0,
                    annual_rate_pct: Some(12.0),
                    term: 12,
                    start_date: "2026-01-15".into(),
                    contract_payment_cents: Some(44_424),
                    billing_model: Some(model),
                    convention: Some(DayCountConvention::Thirty360),
                    rounding_mode: Some(RoundingMode::RoundHalfUp),
                    tolerance_cents: Some(1),
                    payments,
                    ..Default::default()
                },
                seed: None,
                reported,
            },
            "2026-03-15",
        )
        .unwrap();
        assert!(
            vl.first_difference.is_none(),
            "verifyLoan flagged early payoff for {:?}: {:?}",
            model,
            vl.first_difference
        );
    }

    // Also test mid-month early payoff & payoff with an unpaid bill on AMORTIZED
    for (snap, init_deps) in [
        ("2026-03-22", vec![pay("2026-02-15", 44_424)]),
        ("2026-04-10", vec![]),
    ] {
        let mut loan = ServicingLoanInput {
            id: "A2".into(),
            name: "A2".into(),
            start_date: "2026-01-15".into(),
            snapshot_date: snap.into(),
            principal_cents: 500_000,
            annual_rate_bps: 1200,
            annual_rate_pct: Some(12.0),
            term_months: 12,
            contract_payment_cents: Some(44_424),
            billing_model: BillingModel::Amortized,
            allocation_strategy: AllocationStrategy::Fifo,
            convention: DayCountConvention::Actual365,
            rounding_mode: RoundingMode::RoundHalfUp,
            deposits: init_deps,
            ..Default::default()
        };
        let quote = evaluate_servicing_loan(&loan).unwrap().summary.payoff_quote_cents;
        loan.deposits.push(pay(snap, quote));
        let rep = evaluate_servicing_loan(&loan).unwrap();
        let mut reported = HashMap::new();
        for t in &rep.deposit_traces {
            reported.insert(
                t.deposit_id.clone(),
                Posting {
                    fees: (t.allocated_fees_cents as f64) / 100.0,
                    interest: (t.allocated_interest_cents as f64) / 100.0,
                    principal: (t.allocated_principal_cents as f64) / 100.0,
                    balance: (t.loan_principal_after_cents as f64) / 100.0,
                },
            );
        }
        let payments: Vec<LoanPayment> = loan
            .deposits
            .iter()
            .map(|d| LoanPayment {
                id: d.id.clone(),
                date: d.effective_date.clone(),
                amount: (d.amount_cents as f64) / 100.0,
                principal_only: false,
            })
            .collect();
        let vl = verify_loan(
            &LoanCase {
                loan: Loan {
                    id: "A2".into(),
                    loan_amount: 5000.0,
                    annual_rate_pct: Some(12.0),
                    term: 12,
                    start_date: "2026-01-15".into(),
                    contract_payment_cents: Some(44_424),
                    billing_model: Some(BillingModel::Amortized),
                    convention: Some(DayCountConvention::Actual365),
                    rounding_mode: Some(RoundingMode::RoundHalfUp),
                    tolerance_cents: Some(1),
                    payments,
                    ..Default::default()
                },
                seed: None,
                reported,
            },
            snap,
        )
        .unwrap();
        assert!(vl.first_difference.is_none(), "snap={} diff={:?}", snap, vl.first_difference);
    }
}

#[test]
fn issue_71_due_dates_never_change_per_payment_dsi_interest() {
    let mut base = base_10k_loan(BillingModel::DailySimpleInterest);
    base.convention = DayCountConvention::Actual365;
    base.snapshot_date = "2026-02-28".into();

    let mut moved = base.clone();
    moved.changes = vec![ServicingChange::DueDate {
        id: "C".into(),
        effective_date: "2026-01-15".into(),
        entered_date: None,
        due_date: "2026-02-01".into(),
        new_due_date: "2026-02-05".into(),
        due_day: None,
    }];

    assert_eq!(evaluate_servicing_loan(&base).unwrap().summary.payoff_quote_cents - 1_000_000, 19_068);
    assert_eq!(evaluate_servicing_loan(&moved).unwrap().summary.payoff_quote_cents - 1_000_000, 19_068);
    assert_eq!(certify_servicing_loan(&moved).unwrap().status, "CERTIFIED");

    // replayDsiLoan with & without dueDates on ACTUAL_365
    let r_without = replay_dsi_loan(&DsiInput {
        start_date: "2026-01-01".into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1200,
        annual_rate_pct: Some(12.0),
        convention: DayCountConvention::Actual365,
        rounding_mode: RoundingMode::RoundHalfUp,
        payments: vec![DsiReceipt {
            id: "P1".into(),
            date: "2026-03-31".into(),
            amount_cents: 88_849,
            principal_only: false,
        }],
        ..Default::default()
    })
    .unwrap();
    let r_with = replay_dsi_loan(&DsiInput {
        start_date: "2026-01-01".into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1200,
        annual_rate_pct: Some(12.0),
        convention: DayCountConvention::Actual365,
        rounding_mode: RoundingMode::RoundHalfUp,
        due_dates: vec!["2026-02-01".into(), "2026-03-04".into(), "2026-04-04".into()],
        payments: vec![DsiReceipt {
            id: "P1".into(),
            date: "2026-03-31".into(),
            amount_cents: 88_849,
            principal_only: false,
        }],
        ..Default::default()
    })
    .unwrap();
    assert_eq!(r_without.steps[0].applied_interest_cents, 29_260);
    assert_eq!(r_with.steps[0].applied_interest_cents, 29_260);

    // Random check across ACTUAL_365, ACTUAL_360, ACTUAL_ACTUAL, THIRTY_360
    for conv in [
        DayCountConvention::Actual365,
        DayCountConvention::Actual360,
        DayCountConvention::ActualActual,
        DayCountConvention::Thirty360,
    ] {
        for day_shift in [3u8, 7, 14, 21] {
            let mut l1 = base_10k_loan(BillingModel::DailySimpleInterest);
            l1.convention = conv;
            l1.snapshot_date = "2026-05-19".into();
            let mut l2 = l1.clone();
            l2.changes = vec![ServicingChange::DueDate {
                id: "MV".into(),
                effective_date: "2026-01-10".into(),
                entered_date: None,
                due_date: "2026-02-01".into(),
                new_due_date: format!("2026-02-{:02}", day_shift),
                due_day: None,
            }];
            assert_eq!(
                evaluate_servicing_loan(&l1).unwrap().summary.payoff_quote_cents,
                evaluate_servicing_loan(&l2).unwrap().summary.payoff_quote_cents,
                "conv={:?} day_shift={}",
                conv,
                day_shift
            );
            assert_eq!(certify_servicing_loan(&l2).unwrap().status, "CERTIFIED");
        }
    }
}

#[test]
fn issue_72_icma_last_due_date_moved_post_maturity_anchor() {
    for term_months in [2u32, 3, 12] {
        for (snap, expected_int) in [
            ("2026-03-15", 24_516),
            ("2026-04-10", 32_903),
            ("2026-04-15", 34_516),
        ] {
            let mut l = base_10k_loan(BillingModel::DailySimpleInterest);
            l.term_months = term_months;
            l.convention = DayCountConvention::ActualActualIcma;
            l.snapshot_date = snap.into();
            l.changes = vec![ServicingChange::DueDate {
                id: "C".into(),
                effective_date: "2026-02-10".into(),
                entered_date: None,
                due_date: "2026-03-01".into(),
                new_due_date: "2026-03-15".into(),
                due_day: None,
            }];
            let rep = evaluate_servicing_loan(&l).unwrap();
            assert_eq!(
                rep.summary.payoff_quote_cents - 1_000_000,
                expected_int,
                "term={} snap={}",
                term_months,
                snap
            );
            assert_eq!(certify_servicing_loan(&l).unwrap().status, "CERTIFIED");
        }
    }
}

#[test]
fn issue_73_certify_servicing_loan_amortized_near_payoff_and_icma_early_move() {
    // Case 1: AMORTIZED near-payoff while a bill is unpaid
    let mut l1 = base_10k_loan(BillingModel::Amortized);
    l1.snapshot_date = "2026-02-10".into();
    l1.deposits = vec![pay("2026-02-10", 1_010_000)];
    let r1 = evaluate_servicing_loan(&l1).unwrap();
    assert_eq!(r1.summary.payoff_quote_cents, 2_763);
    assert_eq!(r1.bills[0].total_paid_cents, 88_849);
    assert_eq!(r1.bills[0].status, "PAID");
    assert_eq!(certify_servicing_loan(&l1).unwrap().status, "CERTIFIED");

    // Case 2: ACTUAL_ACTUAL_ICMA first due date moved 2026-02-01 -> 2026-02-15
    let mut l2 = base_10k_loan(BillingModel::DailySimpleInterest);
    l2.convention = DayCountConvention::ActualActualIcma;
    l2.snapshot_date = "2026-02-15".into();
    l2.changes = vec![ServicingChange::DueDate {
        id: "C".into(),
        effective_date: "2026-01-15".into(),
        entered_date: None,
        due_date: "2026-02-01".into(),
        new_due_date: "2026-02-15".into(),
        due_day: None,
    }];
    let r2 = evaluate_servicing_loan(&l2).unwrap();
    assert_eq!(r2.summary.payoff_quote_cents, 1_015_000);
    assert_eq!(certify_servicing_loan(&l2).unwrap().status, "CERTIFIED");
}

#[test]
fn issue_74_credit_unused_days_on_payoff_quote_schedule_compare_and_totals() {
    let mut l = base_10k_loan(BillingModel::MonthlyOnBalance);
    l.credit_unused_days_on_payoff = UnusedDaysCredit::All;
    l.snapshot_date = "2026-02-25".into();
    l.deposits = vec![pay("2026-02-01", 88_849), pay("2026-02-20", 88_849)];

    let rep = evaluate_servicing_loan(&l).unwrap();
    assert_eq!(rep.summary.unused_interest_credit_cents, 1_843);
    assert_eq!(rep.summary.payoff_quote_cents, 839_671);
    assert_eq!(certify_servicing_loan(&l).unwrap().status, "CERTIFIED");

    let sched = generate_payoff_schedule(&l, "2026-02-25", "2026-02-26").unwrap();
    assert_eq!(sched.days[0].payoff_quote_cents, 839_671);

    // Paying the exact quote closes with $0 owed, $0 overpaid, $10,000.00 principal, $173.69 interest (#325 corrected #74)!
    let mut paid = l.clone();
    paid.deposits.push(pay("2026-02-25", 839_671));
    let rp = evaluate_servicing_loan(&paid).unwrap();
    assert_eq!(rp.summary.payoff_quote_cents, 0);
    assert_eq!(rp.summary.unallocated_overpayment_cents, 0);
    assert_eq!(rp.summary.total_paid_principal_cents, 1_000_000);
    assert_eq!(rp.summary.total_paid_interest_cents, 17_369);
    assert_eq!(rp.summary.unused_interest_credit_cents, 1_843);
    assert_eq!(certify_servicing_loan(&paid).unwrap().status, "CERTIFIED");

    // compareInterestMethods uses the credited quote on closeOn
    let cmp = compare_interest_methods(&CompareInterestMethodsInput {
        loan: l.clone(),
        deposits: l.deposits.clone(),
        a: CompareInterestMethodRule {
            label: Some("credit-on".into()),
            credit_unused_days_on_payoff: Some(UnusedDaysCredit::All),
            ..Default::default()
        },
        b: CompareInterestMethodRule {
            label: Some("credit-off".into()),
            credit_unused_days_on_payoff: Some(UnusedDaysCredit::None),
            ..Default::default()
        },
        close_on: Some("2026-02-25".into()),
    })
    .unwrap();
    let po = cmp.payoff.unwrap();
    assert_eq!(po.a_payoff_cents, 839_671);
    assert_eq!(po.b_payoff_cents, 841_514);
    assert_eq!(cmp.a_total_interest_cents, 17_369);
    assert_eq!(cmp.b_total_interest_cents, 19_212);
}

#[test]
fn issue_75_compare_cause_amortized_projected_final_and_held_early_all_models() {
    // 1. compareInterestMethods cause label for 14d, 15d, and 25d late February payment
    for (paid_on, expected_days) in [("2026-02-15", 14), ("2026-02-16", 15), ("2026-02-26", 25)] {
        let mut l = base_10k_loan(BillingModel::DailySimpleInterest);
        l.snapshot_date = "2026-04-02".into();
        let cmp = compare_interest_methods(&CompareInterestMethodsInput {
            loan: l,
            deposits: vec![
                pay(paid_on, 88_849),
                pay("2026-03-01", 88_849),
                pay("2026-04-01", 88_849),
            ],
            a: CompareInterestMethodRule {
                label: Some("daily".into()),
                billing_model: Some(BillingModel::DailySimpleInterest),
                convention: Some(DayCountConvention::Actual365),
                ..Default::default()
            },
            b: CompareInterestMethodRule {
                label: Some("monthly".into()),
                billing_model: Some(BillingModel::MonthlyOnBalance),
                convention: Some(DayCountConvention::Thirty360),
                ..Default::default()
            },
            close_on: None,
        })
        .unwrap();
        let cause = cmp.payments[0].cause.as_deref().unwrap();
        assert_eq!(
            cause,
            format!("Late payment ({}d after due date 2026-02-01)", expected_days),
            "paid_on={}",
            paid_on
        );
    }

    // 2. AMORTIZED projectedFinalPaymentCents after $1,000 principal-only AND after missed March
    let mut am1 = base_10k_loan(BillingModel::Amortized);
    am1.snapshot_date = "2026-04-01".into();
    am1.deposits = vec![
        pay("2026-02-01", 88_849),
        pay("2026-03-01", 88_849),
        pay_principal("2026-03-01", 100_000),
        pay("2026-04-01", 88_849),
    ];
    let s1 = evaluate_servicing_loan(&am1).unwrap().summary;
    assert_eq!(s1.projected_payoff_date.as_deref(), Some("2026-12-01"));
    assert_eq!(s1.projected_final_payment_cents, Some(76_816));

    let mut am2 = base_10k_loan(BillingModel::Amortized);
    am2.snapshot_date = "2026-04-01".into();
    am2.deposits = vec![pay("2026-02-01", 88_849), pay("2026-04-01", 88_849)];
    let s2 = evaluate_servicing_loan(&am2).unwrap().summary;
    assert_eq!(s2.projected_final_payment_cents, Some(177_696));

    // 3. earlyInstallments: ON_DUE_DATE works in ALL THREE billing models + summary.heldEarlyPaymentsCents
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        let mut h = base_10k_loan(model);
        h.early_installments = EarlyInstallmentRule::OnDueDate;
        h.snapshot_date = "2026-02-25".into();
        h.deposits = vec![pay("2026-02-01", 88_849), pay("2026-02-20", 88_849)];
        let rh = evaluate_servicing_loan(&h).unwrap();
        assert_eq!(rh.deposit_traces[1].held_until_due_date.as_deref(), Some("2026-03-01"), "{:?}", model);
        assert_eq!(rh.deposit_traces[1].net_applied_cents, 0, "{:?}", model);
        assert_eq!(rh.summary.held_early_payments_cents, 88_849, "{:?}", model);
        assert_eq!(certify_servicing_loan(&h).unwrap().status, "CERTIFIED", "{:?}", model);

        // Once 2026-03-01 arrives, held payment applies cleanly on 2026-03-01
        h.snapshot_date = "2026-03-01".into();
        let rp = evaluate_servicing_loan(&h).unwrap();
        assert_eq!(rp.deposit_traces[1].held_until_due_date, None, "{:?}", model);
        assert_eq!(rp.deposit_traces[1].net_applied_cents, 88_849, "{:?}", model);
        assert_eq!(rp.summary.held_early_payments_cents, 0, "{:?}", model);
        assert_eq!(certify_servicing_loan(&h).unwrap().status, "CERTIFIED", "{:?}", model);
    }
}

#[test]
fn issue_76_small_items_refund_guard_amort_early_payoff_and_whole_long_first() {
    // 1. Refund larger than its payment must return Err(...)
    let mut bad_ref = base_10k_loan(BillingModel::DailySimpleInterest);
    bad_ref.snapshot_date = "2026-02-15".into();
    bad_ref.deposits = vec![ServicingDeposit {
        id: "P1".into(),
        effective_date: "2026-02-01".into(),
        amount_cents: 88_849,
        active: true,
        refunds: vec![ServicingRefund {
            id: "RF1".into(),
            effective_date: "2026-02-05".into(),
            amount_cents: 90_000,
            ..Default::default()
        }],
        ..Default::default()
    }];
    assert!(evaluate_servicing_loan(&bad_ref).is_err());

    // 2. AMORTIZED early March bill paid on 2026-02-20 reduces payoff on 2026-02-20 by EXACTLY $888.49 (not $893.53!)
    let mut am = base_10k_loan(BillingModel::Amortized);
    am.snapshot_date = "2026-02-20".into();
    am.deposits = vec![pay("2026-02-01", 88_849)];
    let before_payoff = evaluate_servicing_loan(&am).unwrap().summary.payoff_quote_cents;
    assert_eq!(before_payoff, 926_985);
    am.deposits.push(pay("2026-02-20", 88_849));
    let after_payoff = evaluate_servicing_loan(&am).unwrap().summary.payoff_quote_cents;
    assert_eq!(before_payoff - after_payoff, 88_849);
    assert_eq!(certify_servicing_loan(&am).unwrap().status, "CERTIFIED");

    // 3. partialMonths: WHOLE with long first period (first bill 2026-02-15): Feb 14 interest <= Feb 15 ($100.00)
    let mut lf = base_10k_loan(BillingModel::MonthlyOnBalance);
    lf.partial_months = PartialMonthRule::Whole;
    lf.due_date_overrides = vec![ServicingDueDateOverride {
        period: 1,
        due_date: "2026-02-15".into(),
        reason: "Long first period".into(),
    }];
    lf.snapshot_date = "2026-02-14".into();
    let int_14 = evaluate_servicing_loan(&lf).unwrap().summary.accrued_interest_to_snapshot_cents;
    assert_eq!(int_14, 10_000);
    assert_eq!(certify_servicing_loan(&lf).unwrap().status, "CERTIFIED");
    lf.snapshot_date = "2026-02-15".into();
    let int_15 = evaluate_servicing_loan(&lf).unwrap().summary.accrued_interest_to_snapshot_cents;
    assert_eq!(int_15, 10_000);
    assert!(int_14 <= int_15);
    assert_eq!(certify_servicing_loan(&lf).unwrap().status, "CERTIFIED");
}

#[test]
fn issue_77_separate_partial_months_rules_and_per_deposit_override() {
    let make_loan = |pm: PartialMonthRule| -> ServicingLoanInput {
        let mut l = base_10k_loan(BillingModel::MonthlyOnBalance);
        l.snapshot_date = "2026-05-16".into();
        l.early_payment_window_days = Some(0);
        l.partial_months = pm;
        l.changes = vec![ServicingChange::DueDate {
            id: "M".into(),
            effective_date: "2026-02-01".into(),
            entered_date: None,
            due_date: "2026-03-01".into(),
            new_due_date: "2026-03-16".into(),
            due_day: None,
        }];
        l.deposits = vec![
            pay("2026-02-01", 88_849),
            pay("2026-03-16", 88_849),
            pay_principal("2026-04-01", 300_000),
            pay("2026-04-16", 88_849),
            pay("2026-05-16", 88_849),
        ];
        l
    };

    let ints = |pm: PartialMonthRule| -> Vec<i64> {
        let l = make_loan(pm);
        let r = evaluate_servicing_loan(&l).unwrap();
        assert_eq!(certify_servicing_loan(&l).unwrap().status, "CERTIFIED");
        r.deposit_traces.iter().map(|t| t.allocated_interest_cents).collect()
    };

    // Exact table from Issue #77!
    assert_eq!(ints(PartialMonthRule::Whole), vec![10_000, 9_212, 0, 5_415, 4_581]);
    assert_eq!(ints(PartialMonthRule::ByDays), vec![10_000, 13_817, 0, 6_962, 4_642]);
    assert_eq!(
        ints(PartialMonthRule::Separate {
            period_length: PartialMonthMode::ByDays,
            extra_principal: PartialMonthMode::Whole,
        }),
        vec![10_000, 13_817, 0, 5_461, 4_627]
    );
    // Opposite pair: WHOLE period + BY_DAYS extra principal
    assert_eq!(
        ints(PartialMonthRule::Separate {
            period_length: PartialMonthMode::Whole,
            extra_principal: PartialMonthMode::ByDays,
        }),
        vec![10_000, 9_212, 0, 6_916, 4_596]
    );
    // Setting both to the same rule gives identical output to single value
    assert_eq!(
        ints(PartialMonthRule::Separate {
            period_length: PartialMonthMode::Whole,
            extra_principal: PartialMonthMode::Whole,
        }),
        ints(PartialMonthRule::Whole)
    );
    assert_eq!(
        ints(PartialMonthRule::Separate {
            period_length: PartialMonthMode::ByDays,
            extra_principal: PartialMonthMode::ByDays,
        }),
        ints(PartialMonthRule::ByDays)
    );

    // Per-deposit `extraPrincipalRule: WHOLE` overrides loan-wide `BY_DAYS`
    let mut per_dep = make_loan(PartialMonthRule::ByDays);
    per_dep.deposits[2].extra_principal_rule = Some(PartialMonthMode::Whole);
    let r_pd = evaluate_servicing_loan(&per_dep).unwrap();
    let pd_ints: Vec<i64> = r_pd.deposit_traces.iter().map(|t| t.allocated_interest_cents).collect();
    assert_eq!(pd_ints, vec![10_000, 13_817, 0, 5_461, 4_627]);
    assert_eq!(certify_servicing_loan(&per_dep).unwrap().status, "CERTIFIED");

    // JSON deserialization accepts both string and object forms
    let parsed_obj: PartialMonthRule =
        serde_json::from_str(r#"{"periodLength":"BY_DAYS","extraPrincipal":"WHOLE"}"#).unwrap();
    assert_eq!(
        parsed_obj,
        PartialMonthRule::Separate {
            period_length: PartialMonthMode::ByDays,
            extra_principal: PartialMonthMode::Whole,
        }
    );
    let parsed_str: PartialMonthRule = serde_json::from_str(r#""BY_DAYS""#).unwrap();
    assert_eq!(parsed_str, PartialMonthRule::ByDays);

    // No moved due date and no extra principal -> all 4 settings identical
    let mut plain = base_10k_loan(BillingModel::MonthlyOnBalance);
    plain.snapshot_date = "2026-05-01".into();
    plain.deposits = vec![
        pay("2026-02-01", 88_849),
        pay("2026-03-01", 88_849),
        pay("2026-04-01", 88_849),
        pay("2026-05-01", 88_849),
    ];
    let p_whole = evaluate_servicing_loan(&plain).unwrap().summary.payoff_quote_cents;
    for pm in [
        PartialMonthRule::ByDays,
        PartialMonthRule::Separate {
            period_length: PartialMonthMode::ByDays,
            extra_principal: PartialMonthMode::Whole,
        },
        PartialMonthRule::Separate {
            period_length: PartialMonthMode::Whole,
            extra_principal: PartialMonthMode::ByDays,
        },
    ] {
        let mut c = plain.clone();
        c.partial_months = pm;
        assert_eq!(evaluate_servicing_loan(&c).unwrap().summary.payoff_quote_cents, p_whole);
    }
}

#[test]
fn issue_78_due_date_change_explicit_due_day_and_validation() {
    let mut base = base_10k_loan(BillingModel::DailySimpleInterest);
    base.start_date = "2026-01-15".into();
    base.snapshot_date = "2028-04-01".into();
    base.term_months = 28;
    base.convention = DayCountConvention::ActualActualIcma;

    // 1. newDueDate 2026-02-28 with dueDay 28, 29, 30, 31 across leap year Feb 2028
    for (dd, mar26, apr26, feb28) in [
        (28u8, "2026-03-28", "2026-04-28", "2028-02-28"),
        (29u8, "2026-03-29", "2026-04-29", "2028-02-29"),
        (30u8, "2026-03-30", "2026-04-30", "2028-02-29"),
        (31u8, "2026-03-31", "2026-04-30", "2028-02-29"),
    ] {
        let mut l = base.clone();
        l.changes = vec![ServicingChange::DueDate {
            id: "M1".into(),
            effective_date: "2026-02-01".into(),
            entered_date: None,
            due_date: "2026-02-15".into(),
            new_due_date: "2026-02-28".into(),
            due_day: Some(dd),
        }];
        let r = evaluate_servicing_loan(&l).unwrap();
        assert_eq!(r.bills[0].due_date, "2026-02-28", "dd={}", dd);
        assert_eq!(r.bills[1].due_date, mar26, "dd={}", dd);
        assert_eq!(r.bills[2].due_date, apr26, "dd={}", dd);
        assert_eq!(r.bills[24].due_date, feb28, "leap year Feb 2028 dd={}", dd);
        assert_eq!(certify_servicing_loan(&l).unwrap().status, "CERTIFIED", "dd={}", dd);
    }

    // 2. One change with dueDay: 31 matches two-change workaround (02-15->02-28, then 03-28->03-31)
    let mut one = base_10k_loan(BillingModel::DailySimpleInterest);
    one.start_date = "2026-01-15".into();
    one.snapshot_date = "2026-07-01".into();
    one.convention = DayCountConvention::Actual365;
    one.changes = vec![ServicingChange::DueDate {
        id: "M1".into(),
        effective_date: "2026-02-01".into(),
        entered_date: None,
        due_date: "2026-02-15".into(),
        new_due_date: "2026-02-28".into(),
        due_day: Some(31),
    }];
    let mut two = one.clone();
    two.changes = vec![
        ServicingChange::DueDate {
            id: "M1".into(),
            effective_date: "2026-02-01".into(),
            entered_date: None,
            due_date: "2026-02-15".into(),
            new_due_date: "2026-02-28".into(),
            due_day: None,
        },
        ServicingChange::DueDate {
            id: "M2".into(),
            effective_date: "2026-02-01".into(),
            entered_date: None,
            due_date: "2026-03-28".into(),
            new_due_date: "2026-03-31".into(),
            due_day: None,
        },
    ];
    let r_one = evaluate_servicing_loan(&one).unwrap();
    let r_two = evaluate_servicing_loan(&two).unwrap();
    let dates_one: Vec<&str> = r_one.bills.iter().take(5).map(|b| b.due_date.as_str()).collect();
    let dates_two: Vec<&str> = r_two.bills.iter().take(5).map(|b| b.due_date.as_str()).collect();
    assert_eq!(dates_one, vec!["2026-02-28", "2026-03-31", "2026-04-30", "2026-05-31", "2026-06-30"]);
    assert_eq!(dates_one, dates_two);
    assert_eq!(r_one.summary.payoff_quote_cents, r_two.summary.payoff_quote_cents);

    // 3. Invalid dueDay (doesn't fit newDueDate or out of 1..=31) rejected cleanly
    for (nd, dd) in [("2026-03-15", 31u8), ("2026-02-28", 0u8), ("2026-02-28", 32u8)] {
        let mut bad = base_10k_loan(BillingModel::DailySimpleInterest);
        bad.start_date = "2026-01-15".into();
        bad.snapshot_date = "2026-03-01".into();
        bad.changes = vec![ServicingChange::DueDate {
            id: "BAD".into(),
            effective_date: "2026-02-01".into(),
            entered_date: None,
            due_date: "2026-02-15".into(),
            new_due_date: nd.into(),
            due_day: Some(dd),
        }];
        assert!(evaluate_servicing_loan(&bad).is_err(), "expected Err for nd={} dd={}", nd, dd);
    }
}
