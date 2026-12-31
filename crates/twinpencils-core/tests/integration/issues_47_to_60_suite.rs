//! Exact regression and feature test suite for GitHub Issues #47–#58 & #60.

use std::collections::HashMap;
use twinpencils_core::calendar::{calculate_payoff_quote, DayCountConvention};
use twinpencils_core::date::Ymd;
use twinpencils_core::dsi::{replay_dsi_loan, DsiInput};
use twinpencils_core::formal_proofs::certify_servicing_loan;
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{
    compare_interest_methods_from_json, evaluate_servicing_loan, AllocationStrategy, BillingModel,
    DatedFeeKind, EarlyInstallmentRule, PartialMonthRule, RateChangePaymentRule, ServicingChange,
    ServicingDatedFee, ServicingDeposit, ServicingDueDateOverride, ServicingFeeItem,
    ServicingInterestAdjustment, ServicingLoanInput, ServicingOpeningState, SkipInterestRule,
    UnusedDaysCredit,
};
use twinpencils_core::verify::{verify_loan, Loan, LoanCase, LoanPayment, Posting};

fn base_10k_loan(model: BillingModel) -> ServicingLoanInput {
    ServicingLoanInput {
        id: "A".into(),
        name: "A".into(),
        start_date: "2026-01-01".into(),
        snapshot_date: "2026-06-20".into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1200,
        annual_rate_pct: Some(12.0),
        term_months: 12,
        contract_payment_cents: Some(88_849),
        billing_model: model,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfUp,
        ..Default::default()
    }
}

fn deps_from(pairs: &[(&str, i64)]) -> Vec<ServicingDeposit> {
    pairs
        .iter()
        .enumerate()
        .map(|(i, &(d, a))| ServicingDeposit {
            id: format!("P{}", i + 1),
            effective_date: d.into(),
            amount_cents: a,
            ..Default::default()
        })
        .collect()
}

#[test]
fn issue_47_per_term_fees_never_collected_before_bill_opens_and_cert_enforces() {
    let due5 = [
        ("2026-02-01", 88_849),
        ("2026-03-01", 88_849),
        ("2026-04-01", 88_849),
        ("2026-05-01", 88_849),
        ("2026-06-01", 88_849),
    ];
    for model in [BillingModel::DailySimpleInterest, BillingModel::MonthlyOnBalance] {
        // $25 fee on bill 5: paid by Payment 5, NOT Payment 1
        let mut l5 = base_10k_loan(model);
        l5.per_term_fees = vec![ServicingFeeItem {
            period: 5,
            fee_cents: 2500,
            label: "Bill 5 fee".into(),
            ..Default::default()
        }];
        l5.deposits = deps_from(&due5);
        let r5 = evaluate_servicing_loan(&l5).unwrap();
        let fees: Vec<i64> = r5.deposit_traces.iter().map(|t| t.allocated_fees_cents).collect();
        assert_eq!(fees, vec![0, 0, 0, 0, 2500], "model={:?}", model);
        let ints: Vec<i64> = r5.deposit_traces.iter().map(|t| t.allocated_interest_cents).collect();
        assert_eq!(&ints[1..5], &[9212, 8415, 7611, 6798], "model={:?}", model);
        assert_eq!(certify_servicing_loan(&l5).unwrap().status, "CERTIFIED");

        // $100 fee on bill 12: never collected during payments 1..5, $0 past due on 2026-06-20
        let mut l12 = base_10k_loan(model);
        l12.per_term_fees = vec![ServicingFeeItem {
            period: 12,
            fee_cents: 10_000,
            label: "Bill 12 fee".into(),
            ..Default::default()
        }];
        l12.deposits = deps_from(&due5);
        let r12 = evaluate_servicing_loan(&l12).unwrap();
        assert!(r12.deposit_traces.iter().all(|t| t.allocated_fees_cents == 0));
        assert_eq!(r12.summary.total_past_due_cents, 0);
        assert_eq!(certify_servicing_loan(&l12).unwrap().status, "CERTIFIED");
    }
}

#[test]
fn issue_48_dated_fee_never_double_counted_toward_next_bill() {
    let fee = vec![ServicingDatedFee {
        id: "F1".into(),
        effective_date: "2026-03-17".into(),
        entered_date: None,
        amount_cents: 1500,
        kind: DatedFeeKind::Late,
        waived_date: None,
        label: String::new(),
        waive_entered_date: None,
        bill_due_date: None,
    }];
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        // May payment $15 short -> $15 past due, 19 days past due
        let mut short = base_10k_loan(model);
        short.snapshot_date = "2026-05-20".into();
        short.fees = fee.clone();
        short.deposits = deps_from(&[
            ("2026-02-01", 88_849),
            ("2026-03-01", 88_849),
            ("2026-04-01", 90_349),
            ("2026-05-01", 87_349),
        ]);
        let rs = evaluate_servicing_loan(&short).unwrap();
        assert_eq!(rs.summary.total_past_due_cents, 1500, "model={:?}", model);
        assert_eq!(rs.highlights.days_past_due, 19, "model={:?}", model);
        assert_eq!(certify_servicing_loan(&short).unwrap().status, "CERTIFIED");

        // May payment in full -> Amortized payment 4 interest = $76.11, total paid interest = $352.38
        let mut full = short.clone();
        full.deposits[3].amount_cents = 88_849;
        let rf = evaluate_servicing_loan(&full).unwrap();
        assert_eq!(rf.summary.total_past_due_cents, 0, "model={:?}", model);
        assert_eq!(rf.deposit_traces[3].allocated_interest_cents, 7611, "model={:?}", model);
        assert_eq!(rf.summary.total_paid_interest_cents, 35_238, "model={:?}", model);
        assert_eq!(certify_servicing_loan(&full).unwrap().status, "CERTIFIED");
    }
}

#[test]
fn issue_49_payoff_one_cent_under_and_exact_mob_quotes() {
    let paid3 = deps_from(&[
        ("2026-02-01", 88_849),
        ("2026-03-01", 88_849),
        ("2026-04-01", 88_849),
    ]);
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        let mut q_loan = base_10k_loan(model);
        q_loan.snapshot_date = "2026-04-10".into();
        q_loan.deposits = paid3.clone();
        let quote = evaluate_servicing_loan(&q_loan).unwrap().summary;
        assert_eq!(quote.payoff_quote_cents, 763_363, "model={:?}", model);
        assert_eq!(quote.accrued_interest_to_snapshot_cents, 2283, "model={:?}", model);

        let mut under = q_loan.clone();
        under.deposits.push(ServicingDeposit {
            id: "PAYOFF".into(),
            effective_date: "2026-04-10".into(),
            amount_cents: quote.payoff_quote_cents - 1,
            ..Default::default()
        });
        let ru = evaluate_servicing_loan(&under).unwrap();
        assert!(!ru.highlights.is_paid_in_full, "model={:?}", model);
        assert_eq!(ru.summary.unallocated_overpayment_cents, 0, "model={:?}", model);
        assert_eq!(ru.summary.payoff_quote_cents, 1, "model={:?}", model);
        assert_eq!(certify_servicing_loan(&under).unwrap().status, "CERTIFIED");

        // Later date 2027-01-15: must NOT resurrect $364.46 of old bills!
        let mut later = under.clone();
        later.snapshot_date = "2027-01-15".into();
        let rl = evaluate_servicing_loan(&later).unwrap();
        assert!(rl.summary.payoff_quote_cents <= 2, "model={:?} later={}", model, rl.summary.payoff_quote_cents);
    }

    // MOB Loan B: exact quote on due date 2026-02-15 (with 28-day window) closes cleanly!
    let mut b = ServicingLoanInput {
        id: "B".into(),
        name: "B".into(),
        start_date: "2026-01-15".into(),
        snapshot_date: "2026-02-15".into(),
        principal_cents: 1_000_000,
        annual_rate_pct: Some(12.0),
        term_months: 24,
        contract_payment_cents: Some(47_073),
        early_payment_window_days: Some(28),
        billing_model: BillingModel::MonthlyOnBalance,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfUp,
        deposits: deps_from(&[("2026-02-15", 47_073)]),
        ..Default::default()
    };
    let qb = evaluate_servicing_loan(&b).unwrap().summary.payoff_quote_cents;
    assert_eq!(qb, 962_927);
    b.deposits.push(ServicingDeposit {
        id: "PAYOFF".into(),
        effective_date: "2026-02-15".into(),
        amount_cents: qb,
        ..Default::default()
    });
    let rb = evaluate_servicing_loan(&b).unwrap();
    assert!(rb.highlights.is_paid_in_full);
    assert_eq!(rb.summary.payoff_quote_cents, 0);
    assert_eq!(rb.summary.unallocated_overpayment_cents, 0);
    assert_eq!(certify_servicing_loan(&b).unwrap().status, "CERTIFIED");

    // MOB Loan A: exact quote before last bill (2026-12-20), both Dec paid and Dec unpaid
    let due11: Vec<(&str, i64)> = vec![
        ("2026-02-01", 88_849),
        ("2026-03-01", 88_849),
        ("2026-04-01", 88_849),
        ("2026-05-01", 88_849),
        ("2026-06-01", 88_849),
        ("2026-07-01", 88_849),
        ("2026-08-01", 88_849),
        ("2026-09-01", 88_849),
        ("2026-10-01", 88_849),
        ("2026-11-01", 88_849),
        ("2026-12-01", 88_849),
    ];
    for count in [11usize, 10] {
        let mut a = base_10k_loan(BillingModel::MonthlyOnBalance);
        a.snapshot_date = "2026-12-20".into();
        a.deposits = deps_from(&due11[..count]);
        let qa = evaluate_servicing_loan(&a).unwrap().summary.payoff_quote_cents;
        a.deposits.push(ServicingDeposit {
            id: "PAYOFF".into(),
            effective_date: "2026-12-20".into(),
            amount_cents: qa,
            ..Default::default()
        });
        let ra = evaluate_servicing_loan(&a).unwrap();
        assert!(ra.highlights.is_paid_in_full, "count={}", count);
        assert_eq!(ra.summary.payoff_quote_cents, 0, "count={}", count);
        assert_eq!(ra.summary.unallocated_overpayment_cents, 0, "count={}", count);
        assert_eq!(certify_servicing_loan(&a).unwrap().status, "CERTIFIED");
    }
}

#[test]
fn issue_50_forgiven_interest_adjustments_principal_and_charge_off_persist() {
    let paid4 = deps_from(&[
        ("2026-02-01", 88_849),
        ("2026-03-01", 88_849),
        ("2026-04-01", 88_849),
        ("2026-05-01", 88_849),
    ]);
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        // FORGIVE $20 interest on 2026-04-16 -> May 1 payment collects $56.11, totalForgiven = 2000 on both 04-30 and 05-01
        let mut l = base_10k_loan(model);
        l.changes = vec![ServicingChange::Forgive {
            id: "F".into(),
            effective_date: "2026-04-16".into(),
            entered_date: None,
            principal_cents: 0,
            interest_cents: 2000,
            fees_cents: 0,
            forgive_remaining: false,
            reason: String::new(),
        }];
        l.snapshot_date = "2026-04-30".into();
        l.deposits = paid4[..3].to_vec();
        assert_eq!(evaluate_servicing_loan(&l).unwrap().summary.total_forgiven_cents, 2000);
        l.snapshot_date = "2026-05-01".into();
        l.deposits = paid4.clone();
        let r5 = evaluate_servicing_loan(&l).unwrap();
        assert_eq!(r5.deposit_traces[3].allocated_interest_cents, 5611, "FORGIVE model={:?}", model);
        assert_eq!(r5.summary.total_forgiven_cents, 2000, "FORGIVE model={:?}", model);
        assert_eq!(certify_servicing_loan(&l).unwrap().status, "CERTIFIED");

        // interestAdjustments -$20 on 2026-04-16 -> May 1 collects $56.11
        let mut adj = base_10k_loan(model);
        adj.snapshot_date = "2026-05-01".into();
        adj.deposits = paid4.clone();
        adj.interest_adjustments = vec![ServicingInterestAdjustment {
            id: "J".into(),
            effective_date: "2026-04-16".into(),
            entered_date: None,
            amount_cents: -2000,
            reason: String::new(),
        }];
        let ra = evaluate_servicing_loan(&adj).unwrap();
        assert_eq!(ra.deposit_traces[3].allocated_interest_cents, 5611, "ADJ model={:?}", model);
        assert_eq!(ra.summary.total_interest_adjustments_cents, -2000);
        assert_eq!(certify_servicing_loan(&adj).unwrap().status, "CERTIFIED");

        // Charge-off on 2026-06-15 must NEVER shrink when $100 arrives on 2026-07-01
        let mut co = base_10k_loan(model);
        co.changes = vec![ServicingChange::Forgive {
            id: "CO".into(),
            effective_date: "2026-06-15".into(),
            entered_date: None,
            principal_cents: 0,
            interest_cents: 0,
            fees_cents: 0,
            forgive_remaining: true,
            reason: String::new(),
        }];
        co.snapshot_date = "2026-06-16".into();
        co.deposits = paid4[..3].to_vec();
        let forg_before = evaluate_servicing_loan(&co).unwrap().summary.total_forgiven_cents;
        co.snapshot_date = "2026-07-02".into();
        co.deposits.push(ServicingDeposit {
            id: "LATE".into(),
            effective_date: "2026-07-01".into(),
            amount_cents: 10_000,
            ..Default::default()
        });
        let forg_after = evaluate_servicing_loan(&co).unwrap().summary.total_forgiven_cents;
        assert_eq!(forg_before, forg_after, "Charge-off drift on {:?}", model);
    }

    // Principal forgiven $500 on 2026-04-16 on DSI is NOT backdated to April 1 -> May interest = $73.60!
    let mut fp = base_10k_loan(BillingModel::DailySimpleInterest);
    fp.snapshot_date = "2026-05-01".into();
    fp.deposits = paid4;
    fp.changes = vec![ServicingChange::Forgive {
        id: "FP".into(),
        effective_date: "2026-04-16".into(),
        entered_date: None,
        principal_cents: 50_000,
        interest_cents: 0,
        fees_cents: 0,
        forgive_remaining: false,
        reason: String::new(),
    }];
    let rfp = evaluate_servicing_loan(&fp).unwrap();
    assert_eq!(rfp.deposit_traces[3].allocated_interest_cents, 7360);
}

#[test]
fn issue_51_skip_rules_rate_recalculate_and_chronological_re_age() {
    // 1. SKIP all 4 interest rules across all 3 models
    for model in [
        BillingModel::Amortized,
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
    ] {
        let run_skip = |rule: SkipInterestRule| {
            let mut l = base_10k_loan(model);
            l.snapshot_date = "2026-04-01".into();
            l.deposits = deps_from(&[("2026-02-01", 88_849), ("2026-04-01", 88_849)]);
            l.changes = vec![ServicingChange::Skip {
                id: "S".into(),
                effective_date: "2026-02-10".into(),
                entered_date: None,
                due_date: "2026-03-01".into(),
                interest: rule,
                extend_term: true,
            }];
            let rep = evaluate_servicing_loan(&l).unwrap();
            assert_eq!(certify_servicing_loan(&l).unwrap().status, "CERTIFIED");
            (
                rep.bills[2].total_due_cents,
                rep.bills.last().unwrap().total_due_cents,
                rep.deposit_traces[1].allocated_interest_cents,
            )
        };
        let (np_apr, np_last, np_int) = run_skip(SkipInterestRule::NextPayments);
        let (nb_apr, nb_last, nb_int) = run_skip(SkipInterestRule::NextBill);
        let (ae_apr, ae_last, ae_int) = run_skip(SkipInterestRule::AtEnd);
        let (wv_apr, _wv_last, wv_int) = run_skip(SkipInterestRule::Waived);

        assert_eq!(np_apr, 88_849);
        assert_eq!(nb_apr, 98_061, "NEXT_BILL April bill mismatch on {:?}", model);
        let expected_nb_last = if model == BillingModel::DailySimpleInterest { 88_846 } else { 88_847 };
        assert_eq!(nb_last, expected_nb_last, "NEXT_BILL last bill mismatch on {:?}", model);
        assert_eq!(ae_apr, 88_849);
        assert_eq!(ae_last, 98_059, "AT_END last bill mismatch on {:?}", model);
        assert_eq!(ae_int, 9212, "AT_END April payment interest mismatch on {:?}", model);
        assert_eq!(wv_apr, 88_849);
        assert_eq!(wv_int, 9212, "WAIVED April payment interest mismatch on {:?}", model);
        assert!(np_int > 18_000 && nb_int > 18_000 && np_last > 98_500);
    }

    // 2. RATE RECALCULATE works even when contractPaymentCents is provided ($866.93)
    for cp in [Some(88_849), None] {
        let mut l = base_10k_loan(BillingModel::DailySimpleInterest);
        l.contract_payment_cents = cp;
        l.snapshot_date = "2026-03-15".into();
        l.deposits = deps_from(&[("2026-02-01", 88_849), ("2026-03-01", 88_849)]);
        l.changes = vec![ServicingChange::Rate {
            id: "R".into(),
            effective_date: "2026-04-01".into(),
            entered_date: None,
            annual_rate_bps: 0,
            annual_rate_pct: Some(6.0),
            until: None,
            payment: RateChangePaymentRule::Recalculate,
            first_due_date: None,
            ignore_floor: false,
            ignore_cap: false,
        }];
        let r = evaluate_servicing_loan(&l).unwrap();
        assert_eq!(r.bills[3].total_due_cents, 86_693, "cp={:?}", cp);
        assert_eq!(r.bills[4].total_due_cents, 86_693, "cp={:?}", cp);
    }

    // 3. RE_AGE stays current after re-age date AND moveMissedToEnd appends 2 bills
    for move_to_end in [true, false] {
        for snap in ["2026-06-15", "2026-07-02", "2026-08-01"] {
            let mut l = base_10k_loan(BillingModel::DailySimpleInterest);
            l.snapshot_date = snap.into();
            l.deposits = deps_from(&[
                ("2026-02-01", 88_849),
                ("2026-03-01", 88_849),
                ("2026-06-01", 88_849),
                ("2026-07-01", 88_849),
                ("2026-08-01", 88_849),
            ])
            .into_iter()
            .filter(|d| d.effective_date.as_str() <= snap)
            .collect();
            l.changes = vec![ServicingChange::ReAge {
                id: "G".into(),
                effective_date: "2026-06-10".into(),
                entered_date: None,
                move_missed_to_end: move_to_end,
                reason: String::new(),
            }];
            let r = evaluate_servicing_loan(&l).unwrap();
            assert_eq!(r.summary.total_past_due_cents, 0, "move={} snap={}", move_to_end, snap);
            assert_eq!(r.highlights.days_past_due, 0, "move={} snap={}", move_to_end, snap);
            if move_to_end {
                assert_eq!(r.bills.last().unwrap().due_date, "2027-03-01");
            } else {
                assert_eq!(r.bills.last().unwrap().due_date, "2027-01-01");
            }
            assert_eq!(certify_servicing_loan(&l).unwrap().status, "CERTIFIED");
        }
    }
}

#[test]
fn issue_52_closing_snapshot_mid_month_early_pay_credit_and_opening_overrides() {
    for model in [
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
        BillingModel::DailySimpleInterest,
    ] {
        // Case 1: on time, stopped 2026-03-16
        let all1 = deps_from(&[
            ("2026-02-01", 88_849),
            ("2026-03-01", 88_849),
            ("2026-04-01", 88_849),
            ("2026-05-01", 88_849),
        ]);
        let before1 = all1[..2].to_vec();
        let after1 = all1[2..].to_vec();
        let mut whole1 = base_10k_loan(model);
        whole1.snapshot_date = "2026-05-02".into();
        whole1.deposits = all1;
        let rw1 = evaluate_servicing_loan(&whole1).unwrap();

        let mut stop1 = base_10k_loan(model);
        stop1.snapshot_date = "2026-03-16".into();
        stop1.deposits = before1;
        let cs1 = evaluate_servicing_loan(&stop1).unwrap().closing_snapshot;
        let mut hand1 = base_10k_loan(model);
        hand1.snapshot_date = "2026-05-02".into();
        hand1.opening = Some(cs1);
        hand1.deposits = after1;
        let rh1 = evaluate_servicing_loan(&hand1).unwrap();
        assert!((rw1.summary.remaining_principal_cents - rh1.summary.remaining_principal_cents).abs() <= 1, "case1 {:?}", model);
        assert_eq!(rh1.summary.total_past_due_cents, 0, "case1 {:?}", model);
        assert_eq!(certify_servicing_loan(&hand1).unwrap().status, "CERTIFIED");

        // Case 2: April paid early on 03-27, stopped 03-28
        let all2 = deps_from(&[
            ("2026-02-01", 88_849),
            ("2026-03-01", 88_849),
            ("2026-03-27", 88_849),
            ("2026-05-01", 88_849),
        ]);
        let before2 = all2[..3].to_vec();
        let after2 = all2[3..].to_vec();
        let mut whole2 = base_10k_loan(model);
        whole2.snapshot_date = "2026-05-02".into();
        whole2.deposits = all2;
        let rw2 = evaluate_servicing_loan(&whole2).unwrap();

        let mut stop2 = base_10k_loan(model);
        stop2.snapshot_date = "2026-03-28".into();
        stop2.deposits = before2;
        let cs2 = evaluate_servicing_loan(&stop2).unwrap().closing_snapshot;
        assert_eq!(cs2.next_due_date, "2026-05-01", "case2 nextDueDate {:?}", model);
        let mut hand2 = base_10k_loan(model);
        hand2.snapshot_date = "2026-05-02".into();
        hand2.opening = Some(cs2);
        hand2.deposits = after2;
        let rh2 = evaluate_servicing_loan(&hand2).unwrap();
        assert!((rw2.summary.remaining_principal_cents - rh2.summary.remaining_principal_cents).abs() <= 2, "case2 {:?}", model);
        assert_eq!(rh2.summary.total_past_due_cents, 0, "case2 {:?}", model);
        assert_eq!(certify_servicing_loan(&hand2).unwrap().status, "CERTIFIED");
    }

    // Case 3: $150 interest credit preserved across closingSnapshot -> opening on DSI
    let credit = vec![ServicingInterestAdjustment {
        id: "J".into(),
        effective_date: "2026-03-10".into(),
        entered_date: None,
        amount_cents: -15_000,
        reason: String::new(),
    }];
    let all3 = deps_from(&[
        ("2026-02-01", 88_849),
        ("2026-03-01", 88_849),
        ("2026-04-01", 88_849),
        ("2026-05-01", 88_849),
    ]);
    let before3 = all3[..2].to_vec();
    let after3 = all3[2..].to_vec();
    let mut w3 = base_10k_loan(BillingModel::DailySimpleInterest);
    w3.snapshot_date = "2026-05-02".into();
    w3.interest_adjustments = credit.clone();
    w3.deposits = all3;
    let rw3 = evaluate_servicing_loan(&w3).unwrap();

    let mut s3 = base_10k_loan(BillingModel::DailySimpleInterest);
    s3.snapshot_date = "2026-03-16".into();
    s3.interest_adjustments = credit;
    s3.deposits = before3;
    let cs3 = evaluate_servicing_loan(&s3).unwrap().closing_snapshot;
    assert!(cs3.unpaid_interest_cents < 0, "Negative credit must be preserved in closingSnapshot");
    let mut h3 = base_10k_loan(BillingModel::DailySimpleInterest);
    h3.snapshot_date = "2026-05-02".into();
    h3.opening = Some(cs3);
    h3.deposits = after3;
    let rh3 = evaluate_servicing_loan(&h3).unwrap();
    assert_eq!(rh3.deposit_traces[0].allocated_interest_cents, 0);
    assert!((rh3.deposit_traces[1].allocated_interest_cents - rw3.deposit_traces[3].allocated_interest_cents).abs() <= 1);

    // Case 4: opening + dueDateOverrides works cleanly
    let mut ov = base_10k_loan(BillingModel::DailySimpleInterest);
    ov.snapshot_date = "2026-06-01".into();
    ov.opening = Some(ServicingOpeningState {
        as_of: "2026-04-01".into(),
        principal_cents: 761_080,
        next_due_date: "2026-05-01".into(),
        payments_left: 9,
        ..Default::default()
    });
    ov.due_date_overrides = vec![ServicingDueDateOverride {
        period: 1,
        due_date: "2026-05-10".into(),
        reason: "Shifted first post-opening bill".into(),
    }];
    let rov = evaluate_servicing_loan(&ov).unwrap();
    assert_eq!(rov.bills[0].due_date, "2026-05-10");
}

#[test]
fn issue_53_actual_actual_icma_moved_due_date_and_opening() {
    let deps = deps_from(&[
        ("2026-02-18", 88_849),
        ("2026-03-18", 88_849),
        ("2026-04-25", 88_849),
        ("2026-05-25", 88_849),
        ("2026-06-25", 88_849),
        ("2026-07-25", 88_849),
    ]);
    let overrides: Vec<ServicingDueDateOverride> = (0..10u32)
        .map(|i| ServicingDueDateOverride {
            period: i + 3,
            due_date: Ymd::new(2026, 4, 25).unwrap().add_months(i as i32, Some(25)).to_iso(),
            reason: String::new(),
        })
        .collect();
    let due_change = vec![ServicingChange::DueDate {
        id: "D".into(),
        effective_date: "2026-04-01".into(),
        entered_date: None,
        due_date: "2026-04-18".into(),
        new_due_date: "2026-04-25".into(),
        due_day: None,
    }];

    for use_changes in [true, false] {
        for model in [BillingModel::DailySimpleInterest, BillingModel::Amortized] {
            let mut l = base_10k_loan(model);
            l.start_date = "2026-01-18".into();
            l.snapshot_date = "2026-08-01".into();
            l.convention = DayCountConvention::ActualActualIcma;
            l.deposits = deps.clone();
            if use_changes {
                l.changes = due_change.clone();
            } else {
                l.due_date_overrides = overrides.clone();
            }
            let r = evaluate_servicing_loan(&l).unwrap();
            let months: Vec<String> = r
                .deposit_traces
                .iter()
                .map(|t| format!("{:.3}", (t.allocated_interest_cents as f64) / ((t.loan_principal_before_cents as f64) * 0.01)))
                .collect();
            assert_eq!(
                months,
                vec!["1.000", "1.000", "1.233", "1.000", "1.000", "1.000"],
                "use_changes={} model={:?}",
                use_changes,
                model
            );
            assert_eq!(certify_servicing_loan(&l).unwrap().status, "CERTIFIED");
        }
    }

    // Opening between due dates: 2026-01-10 -> $116.13, 2026-01-20 -> $83.87
    for (as_of, expected_int) in [("2026-01-10", 11_613), ("2026-01-20", 8_387)] {
        let mut l = base_10k_loan(BillingModel::DailySimpleInterest);
        l.start_date = as_of.into();
        l.snapshot_date = "2026-02-15".into();
        l.convention = DayCountConvention::ActualActualIcma;
        l.opening = Some(ServicingOpeningState {
            as_of: as_of.into(),
            principal_cents: 1_000_000,
            next_due_date: "2026-02-15".into(),
            payments_left: 12,
            ..Default::default()
        });
        l.deposits = deps_from(&[("2026-02-15", 88_849)]);
        let r = evaluate_servicing_loan(&l).unwrap();
        assert_eq!(r.deposit_traces[0].allocated_interest_cents, expected_int, "as_of={}", as_of);
        assert_eq!(certify_servicing_loan(&l).unwrap().status, "CERTIFIED");
    }
}

#[test]
fn issue_54_thirty_360_us_31st_rule_matches_across_all_apis() {
    let mut l = base_10k_loan(BillingModel::DailySimpleInterest);
    l.start_date = "2026-06-07".into();
    l.snapshot_date = "2026-07-31".into();
    l.principal_cents = 1_200_000;
    l.convention = DayCountConvention::Thirty360Us;
    let serv = evaluate_servicing_loan(&l).unwrap().summary.accrued_interest_to_snapshot_cents;
    let dsi = replay_dsi_loan(&DsiInput {
        start_date: "2026-06-07".into(),
        principal_cents: 1_200_000,
        annual_rate_bps: 1200,
        convention: DayCountConvention::Thirty360Us,
        rounding_mode: RoundingMode::RoundHalfUp,
        as_of: Some("2026-07-31".into()),
        ..Default::default()
    })
    .unwrap()
    .ending_unpaid_interest_cents;
    let quote = calculate_payoff_quote(
        1_200_000,
        1200,
        "2026-06-07",
        "2026-07-31",
        DayCountConvention::Thirty360Us,
        RoundingMode::RoundHalfUp,
        0,
    )
    .unwrap()
    .accrued_interest_cents;
    assert_eq!(serv, 21_600);
    assert_eq!(dsi, 21_600);
    assert_eq!(quote, 21_600);
}

#[test]
fn issue_55_and_57_verify_loan_mob_early_window_and_annual_rate_pct() {
    let paid = [("2026-02-01", 88_849), ("2026-03-01", 50_000), ("2026-03-25", 88_849)];
    let mut l = base_10k_loan(BillingModel::MonthlyOnBalance);
    l.snapshot_date = "2026-04-15".into();
    l.deposits = deps_from(&paid);
    let r = evaluate_servicing_loan(&l).unwrap();
    // #149: $388.49 settles overdue March; the remaining $500.00 pays the April bill (1% of $8,415.xx = $84.15).
    assert_eq!(r.deposit_traces[2].allocated_interest_cents, 8_415);

    let mut reported = HashMap::new();
    for t in &r.deposit_traces {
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
    let vc = LoanCase {
        loan: Loan {
            id: "A".into(),
            loan_amount: 10_000.0,
            annual_interest_rate: 0.0,
            annual_rate_pct: Some(12.0), // #57: verifyLoan accepts annualRatePct!
            term: 12,
            start_date: "2026-01-01".into(),
            due_day: Some(1),
            contract_payment_cents: Some(88_849),
            billing_model: Some(BillingModel::MonthlyOnBalance),
            convention: Some(DayCountConvention::Thirty360),
            rounding_mode: Some(RoundingMode::RoundHalfUp),
            payments: paid
                .iter()
                .enumerate()
                .map(|(i, &(d, a))| LoanPayment {
                    id: format!("P{}", i + 1),
                    date: d.into(),
                    amount: (a as f64) / 100.0,
                    principal_only: false,
                })
                .collect(),
            ..Default::default()
        },
        reported: reported.clone(),
        seed: None,
    };
    let vl = verify_loan(&vc, "2026-04-15").unwrap();
    assert!(vl.first_difference.is_none());

    // #57: Passing annualInterestRate = 12 gives helpful fraction error message
    let mut bad = vc.clone();
    bad.loan.annual_rate_pct = None;
    bad.loan.annual_interest_rate = 12.0;
    let err = verify_loan(&bad, "2026-04-15").unwrap_err();
    assert!(err.contains("annualInterestRate is a fraction: use 0.12 for 12%"), "err={}", err);

    // #57: opening without unpaidInterestCents deserializes cleanly
    let json = r#"{
        "id":"A","name":"A","startDate":"2026-01-01","snapshotDate":"2026-04-15",
        "principalCents":1000000,"annualRatePct":12,"termMonths":12,"contractPaymentCents":88849,
        "billingModel":"DAILY_SIMPLE_INTEREST","allocationStrategy":"FIFO",
        "convention":"THIRTY_360","roundingMode":"ROUND_HALF_UP",
        "opening":{"asOf":"2026-04-01","principalCents":761080,"nextDueDate":"2026-05-01","paymentsLeft":9}
    }"#;
    let parsed: ServicingLoanInput = serde_json::from_str(json).unwrap();
    assert!(evaluate_servicing_loan(&parsed).unwrap().summary.payoff_quote_cents > 761_080);
}

#[test]
fn issue_56_mob_rate_change_partial_months_per_deposit_window_and_unused_days() {
    let paid4 = deps_from(&[
        ("2026-02-01", 88_849),
        ("2026-03-01", 88_849),
        ("2026-04-01", 88_849),
        ("2026-05-01", 88_849),
    ]);
    // 1. Rate cut on 2026-04-01 never reaches back over March -> April 1 interest = $84.15
    for pm in [PartialMonthRule::Whole, PartialMonthRule::ByDays] {
        let mut l = base_10k_loan(BillingModel::MonthlyOnBalance);
        l.snapshot_date = "2026-05-01".into();
        l.early_payment_window_days = Some(3);
        l.partial_months = pm;
        l.deposits = paid4.clone();
        l.changes = vec![ServicingChange::Rate {
            id: "R".into(),
            effective_date: "2026-04-01".into(),
            entered_date: None,
            annual_rate_bps: 0,
            annual_rate_pct: Some(6.0),
            until: None,
            payment: RateChangePaymentRule::Keep,
            first_due_date: None,
            ignore_floor: false,
            ignore_cap: false,
        }];
        let r = evaluate_servicing_loan(&l).unwrap();
        assert_eq!(r.deposit_traces[2].allocated_interest_cents, 8415, "pm={:?}", pm);
        assert_eq!(certify_servicing_loan(&l).unwrap().status, "CERTIFIED");
    }

    // Rate cut on 2026-03-16 under BY_DAYS -> split by days = $63.12
    let mut mid_rate = base_10k_loan(BillingModel::MonthlyOnBalance);
    mid_rate.snapshot_date = "2026-05-01".into();
    mid_rate.partial_months = PartialMonthRule::ByDays;
    mid_rate.deposits = paid4.clone();
    mid_rate.changes = vec![ServicingChange::Rate {
        id: "R".into(),
        effective_date: "2026-03-16".into(),
        entered_date: None,
        annual_rate_bps: 0,
        annual_rate_pct: Some(6.0),
        until: None,
        payment: RateChangePaymentRule::Keep,
        first_due_date: None,
        ignore_floor: false,
        ignore_cap: false,
    }];
    let rm = evaluate_servicing_loan(&mid_rate).unwrap();
    assert_eq!(rm.deposit_traces[2].allocated_interest_cents, 6312);
    assert_eq!(certify_servicing_loan(&mid_rate).unwrap().status, "CERTIFIED");

    // 2. $7,000 extra principal on 2026-04-21: bill and payoff quote follow the same rule!
    let mut extra = paid4[..3].to_vec();
    extra.push(ServicingDeposit {
        id: "X".into(),
        effective_date: "2026-04-21".into(),
        amount_cents: 700_000,
        ..Default::default()
    });
    // Under BY_DAYS: 20 days @ $7,610.80 + 10 days @ $610.80 = $52.78 on May 1 (monotone from Apr 30 $52.57)
    let mut by_days = base_10k_loan(BillingModel::MonthlyOnBalance);
    by_days.early_payment_window_days = Some(3);
    by_days.partial_months = PartialMonthRule::ByDays;
    by_days.deposits = extra.clone();
    by_days.snapshot_date = "2026-04-30".into();
    let i_apr30 = evaluate_servicing_loan(&by_days).unwrap().summary.accrued_interest_to_snapshot_cents;
    by_days.snapshot_date = "2026-05-01".into();
    let i_may1 = evaluate_servicing_loan(&by_days).unwrap().summary.accrued_interest_to_snapshot_cents;
    assert_eq!(i_may1, 5278);
    assert!(i_may1 >= i_apr30);

    // Under WHOLE: Apr 30 stub uses lower balance ($5.90), May 1 bill uses lower balance ($6.11) — monotone!
    let mut whole = base_10k_loan(BillingModel::MonthlyOnBalance);
    whole.early_payment_window_days = Some(3);
    whole.partial_months = PartialMonthRule::Whole;
    whole.deposits = extra;
    whole.snapshot_date = "2026-04-30".into();
    let w_apr30 = evaluate_servicing_loan(&whole).unwrap().summary.accrued_interest_to_snapshot_cents;
    whole.snapshot_date = "2026-05-01".into();
    let w_may1 = evaluate_servicing_loan(&whole).unwrap().summary.accrued_interest_to_snapshot_cents;
    assert_eq!(w_may1, 611);
    assert!(w_may1 >= w_apr30);

    // 3. Long first period 2026-01-10 -> 2026-02-15 under BY_DAYS = $116.67
    let mut long1 = base_10k_loan(BillingModel::MonthlyOnBalance);
    long1.start_date = "2026-01-10".into();
    long1.snapshot_date = "2026-02-15".into();
    long1.partial_months = PartialMonthRule::ByDays;
    long1.due_date_overrides = vec![ServicingDueDateOverride {
        period: 1,
        due_date: "2026-02-15".into(),
        reason: String::new(),
    }];
    let rl1 = evaluate_servicing_loan(&long1).unwrap();
    assert_eq!(rl1.summary.accrued_interest_to_snapshot_cents, 11_667);

    // 4a. Per-deposit earlyPaymentWindowDays (5d default vs 20d manual override)
    let mut pw = base_10k_loan(BillingModel::MonthlyOnBalance);
    pw.early_payment_window_days = Some(5);
    pw.snapshot_date = "2026-01-20".into();
    pw.deposits = vec![ServicingDeposit {
        id: "MANUAL".into(),
        effective_date: "2026-01-15".into(),
        amount_cents: 88_849,
        early_payment_window_days: Some(20),
        ..Default::default()
    }];
    let rpw = evaluate_servicing_loan(&pw).unwrap();
    assert_eq!(rpw.deposit_traces[0].allocated_interest_cents, 10_000);
    assert_eq!(certify_servicing_loan(&pw).unwrap().status, "CERTIFIED");

    // 4b. creditUnusedDaysOnPayoff credits unused days when paying off before an early-paid due date
    let mut cu = base_10k_loan(BillingModel::MonthlyOnBalance);
    cu.early_payment_window_days = Some(15);
    cu.credit_unused_days_on_payoff = UnusedDaysCredit::All;
    cu.snapshot_date = "2026-01-25".into();
    cu.deposits = vec![
        ServicingDeposit {
            id: "EARLY".into(),
            effective_date: "2026-01-20".into(), // pays full Feb 1 month ($100)
            amount_cents: 88_849,
            ..Default::default()
        },
        ServicingDeposit {
            id: "PAYOFF".into(),
            effective_date: "2026-01-25".into(), // 6 unused days credited!
            amount_cents: 921_151,
            ..Default::default()
        },
    ];
    let rcu = evaluate_servicing_loan(&cu).unwrap();
    assert!(rcu.highlights.is_paid_in_full);
    assert!(rcu.summary.unallocated_overpayment_cents > 0, "Unused days credit must reduce payoff needed");
    assert_eq!(certify_servicing_loan(&cu).unwrap().status, "CERTIFIED");
}

#[test]
fn issue_58_compare_interest_methods_exact_table() {
    let json = r#"{
        "loan": {
            "id": "A", "name": "A", "startDate": "2026-01-01",
            "principalCents": 1000000, "annualRatePct": 12, "termMonths": 12,
            "contractPaymentCents": 88849, "allocationStrategy": "FIFO", "roundingMode": "ROUND_HALF_UP"
        },
        "deposits": [
            {"id":"P1","effectiveDate":"2026-02-01","amountCents":88849},
            {"id":"P2","effectiveDate":"2026-03-11","amountCents":88849},
            {"id":"P3","effectiveDate":"2026-04-01","amountCents":88849},
            {"id":"P4","effectiveDate":"2026-05-21","amountCents":88849},
            {"id":"P5","effectiveDate":"2026-06-01","amountCents":88849},
            {"id":"P6","effectiveDate":"2026-07-01","amountCents":88849},
            {"id":"P7","effectiveDate":"2026-08-01","amountCents":88849}
        ],
        "a": {"label": "Daily ACTUAL/365", "billingModel": "DAILY_SIMPLE_INTEREST", "convention": "ACTUAL_365"},
        "b": {"label": "Monthly on balance", "billingModel": "MONTHLY_ON_BALANCE", "convention": "THIRTY_360", "earlyPaymentWindowDays": 3},
        "closeOn": "2026-08-15"
    }"#;
    let rep = compare_interest_methods_from_json(json).unwrap();
    assert_eq!(rep.payments.len(), 8);
    assert_eq!(rep.a_total_interest_cents, 55_654);
    assert_eq!(rep.b_total_interest_cents, 55_175);
    assert_eq!(rep.total_interest_diff_cents, 479);
    let a_ints: Vec<i64> = rep.payments.iter().map(|p| p.a_interest_cents).collect();
    let b_ints: Vec<i64> = rep.payments.iter().map(|p| p.b_interest_cents).collect();
    assert_eq!(a_ints, vec![10192, 11510, 5827, 12509, 2476, 5901, 5252, 1987]);
    assert_eq!(b_ints, vec![10000, 9212, 8415, 7611, 6798, 5978, 5149, 2012]);
    assert!(rep.payoff.is_some());
    assert!(rep.payments[1].cause.as_deref().unwrap().contains("Late payment"));
}

#[test]
fn issue_60_held_early_payment_and_projected_payoff_date() {
    // 1. Held early payment under earlyInstallments = ON_DUE_DATE
    let mut held = base_10k_loan(BillingModel::DailySimpleInterest);
    held.early_installments = EarlyInstallmentRule::OnDueDate;
    held.snapshot_date = "2026-02-25".into();
    held.deposits = deps_from(&[("2026-02-01", 88_849), ("2026-02-20", 88_849)]);
    let rh = evaluate_servicing_loan(&held).unwrap();
    assert_eq!(rh.deposit_traces[1].held_until_due_date.as_deref(), Some("2026-03-01"));
    assert_eq!(rh.deposit_traces[1].allocated_interest_cents, 0);
    assert_eq!(rh.deposit_traces[1].allocated_principal_cents, 0);
    assert_eq!(certify_servicing_loan(&held).unwrap().status, "CERTIFIED");

    // Once March 1 arrives, it posts cleanly with $92.12 interest!
    held.snapshot_date = "2026-03-01".into();
    let rp = evaluate_servicing_loan(&held).unwrap();
    assert_eq!(rp.deposit_traces[1].held_until_due_date, None);
    assert_eq!(rp.deposit_traces[1].allocated_interest_cents, 9212);
    assert_eq!(certify_servicing_loan(&held).unwrap().status, "CERTIFIED");

    // 2. Projected payoff date & final payment shortens after $1,000 extra principal curtailment
    let mut proj = base_10k_loan(BillingModel::DailySimpleInterest);
    proj.snapshot_date = "2026-03-01".into();
    let mut extra_prin = ServicingDeposit {
        id: "P3_EXTRA".into(),
        effective_date: "2026-03-01".into(),
        amount_cents: 100_000,
        apply_to: vec!["PRINCIPAL".into()],
        ..Default::default()
    };
    extra_prin.active = true;
    let mut deps_proj = deps_from(&[("2026-02-01", 88_849), ("2026-03-01", 88_849)]);
    deps_proj.push(extra_prin);
    proj.deposits = deps_proj;
    let rproj = evaluate_servicing_loan(&proj).unwrap();
    assert_eq!(rproj.summary.projected_payoff_date.as_deref(), Some("2026-12-01"));
    assert_eq!(rproj.summary.projected_remaining_payments, 9);
    assert!(rproj.summary.projected_final_payment_cents.unwrap() < 88_849);
}

#[test]
fn issue_62_within_billing_period_real_due_dates_across_all_three_apis() {
    use twinpencils_core::dsi::{DsiInterestRoundingRule, DsiReceipt};
    use twinpencils_core::verify::{verify_loan, Loan, LoanCase, LoanPayment, Posting};

    // Case 1: Due day moves from 15th to 28th starting period 3 (2026-04-28)
    let dates1 = ["2026-02-15", "2026-03-12", "2026-04-27", "2026-05-31", "2026-07-04", "2026-08-01"];
    let expected1 = vec![15279i64, 12065, 21653, 15763, 15420, 12413];
    let ov1 = vec![ServicingDueDateOverride {
        period: 3,
        due_date: "2026-04-28".into(),
        reason: "Move due day to 28th".into(),
    }];

    // 1a. replay_dsi_loan with due_date_overrides
    let dsi1 = replay_dsi_loan(&DsiInput {
        start_date: "2026-01-15".into(),
        principal_cents: 1_000_000,
        annual_rate_pct: Some(17.99),
        convention: DayCountConvention::Actual365,
        rounding_mode: RoundingMode::RoundHalfUp,
        interest_rounding_rule: DsiInterestRoundingRule::WithinBillingPeriod,
        due_day: Some(15),
        due_date_overrides: ov1.clone(),
        payments: dates1
            .iter()
            .enumerate()
            .map(|(i, &d)| DsiReceipt {
                id: format!("P{}", i + 1),
                date: d.into(),
                amount_cents: 36_138,
                principal_only: false,
            })
            .collect(),
        as_of: Some("2026-08-10".into()),
        ..Default::default()
    })
    .unwrap();
    let dsi1_ints: Vec<i64> = dsi1.steps.iter().map(|s| s.applied_interest_cents).collect();
    assert_eq!(dsi1_ints, expected1);
    assert_eq!(dsi1.payoff_as_of_cents, 879_650);

    // 1b. evaluate_servicing_loan + certify_servicing_loan with interest_rounding_rule = WITHIN_BILLING_PERIOD
    let mut srv1 = base_10k_loan(BillingModel::DailySimpleInterest);
    srv1.start_date = "2026-01-15".into();
    srv1.snapshot_date = "2026-08-10".into();
    srv1.annual_rate_bps = 0;
    srv1.annual_rate_pct = Some(17.99);
    srv1.term_months = 36;
    srv1.contract_payment_cents = Some(36_138);
    srv1.convention = DayCountConvention::Actual365;
    srv1.rounding_mode = RoundingMode::RoundHalfUp;
    srv1.interest_rounding_rule = DsiInterestRoundingRule::WithinBillingPeriod;
    srv1.changes = vec![ServicingChange::DueDate {
        id: "MV".into(),
        effective_date: "2026-04-01".into(),
        entered_date: None,
        due_date: "2026-04-15".into(),
        new_due_date: "2026-04-28".into(),
        due_day: None,
    }];
    srv1.deposits = dates1
        .iter()
        .enumerate()
        .map(|(i, &d)| ServicingDeposit {
            id: format!("P{}", i + 1),
            effective_date: d.into(),
            amount_cents: 36_138,
            ..Default::default()
        })
        .collect();
    let r_srv1 = evaluate_servicing_loan(&srv1).unwrap();
    let srv1_ints: Vec<i64> = r_srv1.deposit_traces.iter().map(|t| t.allocated_interest_cents).collect();
    assert_eq!(srv1_ints, expected1);
    assert_eq!(r_srv1.summary.payoff_quote_cents, 879_650);
    assert_eq!(certify_servicing_loan(&srv1).unwrap().status, "CERTIFIED");

    // 1c. verify_loan with due_date_overrides
    let mut rep1 = HashMap::new();
    for s in &dsi1.steps {
        rep1.insert(
            s.id.clone(),
            Posting {
                fees: 0.0,
                interest: (s.applied_interest_cents as f64) / 100.0,
                principal: (s.applied_principal_cents as f64) / 100.0,
                balance: (s.closing_principal_cents as f64) / 100.0,
            },
        );
    }
    let vl1 = verify_loan(
        &LoanCase {
            loan: Loan {
                id: "M62-1".into(),
                loan_amount: 10_000.0,
                annual_rate_pct: Some(17.99),
                term: 36,
                start_date: "2026-01-15".into(),
                billing_model: Some(BillingModel::DailySimpleInterest),
                convention: Some(DayCountConvention::Actual365),
                rounding_mode: Some(RoundingMode::RoundHalfUp),
                interest_rounding_rule: Some(DsiInterestRoundingRule::WithinBillingPeriod),
                due_day: Some(15),
                due_date_overrides: ov1,
                payments: dates1
                    .iter()
                    .enumerate()
                    .map(|(i, &d)| LoanPayment {
                        id: format!("P{}", i + 1),
                        date: d.into(),
                        amount: 361.38,
                        principal_only: false,
                    })
                    .collect(),
                ..Default::default()
            },
            reported: rep1,
            seed: None,
        },
        "2026-08-10",
    )
    .unwrap();
    assert!(vl1.first_difference.is_none());

    // Case 2: First bill February 28 (44-day first period, no bogus Jan 28 reset!)
    let dates2 = ["2026-03-03", "2026-04-03", "2026-05-03", "2026-05-24", "2026-06-26", "2026-07-29"];
    let expected2 = vec![23166i64, 15081, 14284, 9772, 14927, 14583];
    let dsi2 = replay_dsi_loan(&DsiInput {
        start_date: "2026-01-15".into(),
        principal_cents: 1_000_000,
        annual_rate_pct: Some(17.99),
        convention: DayCountConvention::Actual365,
        rounding_mode: RoundingMode::RoundHalfUp,
        interest_rounding_rule: DsiInterestRoundingRule::WithinBillingPeriod,
        due_day: Some(28),
        first_due_date: Some("2026-02-28".into()),
        payments: dates2
            .iter()
            .enumerate()
            .map(|(i, &d)| DsiReceipt {
                id: format!("P{}", i + 1),
                date: d.into(),
                amount_cents: 36_138,
                principal_only: false,
            })
            .collect(),
        as_of: Some("2026-08-10".into()),
        ..Default::default()
    })
    .unwrap();
    let dsi2_ints: Vec<i64> = dsi2.steps.iter().map(|s| s.applied_interest_cents).collect();
    assert_eq!(dsi2_ints, expected2);
    assert_eq!(dsi2.payoff_as_of_cents, 880_160);

    // 2b. evaluate_servicing_loan + certify_servicing_loan with long first period 2026-02-28
    let mut srv2 = srv1.clone();
    srv2.changes.clear();
    srv2.due_date_overrides = (0..36u32)
        .map(|i| ServicingDueDateOverride {
            period: i + 1,
            due_date: Ymd::new(2026, 2, 28).unwrap().add_months(i as i32, Some(28)).to_iso(),
            reason: String::new(),
        })
        .collect();
    srv2.deposits = dates2
        .iter()
        .enumerate()
        .map(|(i, &d)| ServicingDeposit {
            id: format!("P{}", i + 1),
            effective_date: d.into(),
            amount_cents: 36_138,
            ..Default::default()
        })
        .collect();
    let r_srv2 = evaluate_servicing_loan(&srv2).unwrap();
    let srv2_ints: Vec<i64> = r_srv2.deposit_traces.iter().map(|t| t.allocated_interest_cents).collect();
    assert_eq!(srv2_ints, expected2);
    assert_eq!(r_srv2.summary.payoff_quote_cents, 880_160);
    assert_eq!(certify_servicing_loan(&srv2).unwrap().status, "CERTIFIED");

    // 2c. verify_loan with first_due_date
    let mut rep2 = HashMap::new();
    for s in &dsi2.steps {
        rep2.insert(
            s.id.clone(),
            Posting {
                fees: 0.0,
                interest: (s.applied_interest_cents as f64) / 100.0,
                principal: (s.applied_principal_cents as f64) / 100.0,
                balance: (s.closing_principal_cents as f64) / 100.0,
            },
        );
    }
    let vl2 = verify_loan(
        &LoanCase {
            loan: Loan {
                id: "M62-2".into(),
                loan_amount: 10_000.0,
                annual_rate_pct: Some(17.99),
                term: 36,
                start_date: "2026-01-15".into(),
                billing_model: Some(BillingModel::DailySimpleInterest),
                convention: Some(DayCountConvention::Actual365),
                rounding_mode: Some(RoundingMode::RoundHalfUp),
                interest_rounding_rule: Some(DsiInterestRoundingRule::WithinBillingPeriod),
                due_day: Some(28),
                first_due_date: Some("2026-02-28".into()),
                payments: dates2
                    .iter()
                    .enumerate()
                    .map(|(i, &d)| LoanPayment {
                        id: format!("P{}", i + 1),
                        date: d.into(),
                        amount: 361.38,
                        principal_only: false,
                    })
                    .collect(),
                ..Default::default()
            },
            reported: rep2,
            seed: None,
        },
        "2026-08-10",
    )
    .unwrap();
    assert!(vl2.first_difference.is_none());

    // 3. Randomized parity check (#62): 100 moved-due-date loans + 100 long-first-period (>1 month) loans
    // verify 0 differences across replay_dsi_loan, evaluate_servicing_loan (+ certify), and verify_loan!
    let mut seed: u64 = 0xC0DE_0062_9911_7733;
    let mut next_u64 = || -> u64 {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    for mode_idx in 0..2 {
        for case_i in 0..100u32 {
            let start_day = 1 + (next_u64() % 28) as u8;
            let start = Ymd::new(2026, 1, start_day).unwrap();
            let prin = 500_000 + ((next_u64() % 20) as i64) * 50_000;
            let rate_bps = 799 + ((next_u64() % 1800) as i64);
            let pmt = 45_000 + ((next_u64() % 30_000) as i64);

            let (due_dates_ymd, first_due_opt, ov_list) = if mode_idx == 0 {
                    // Moved due date on period 3..12
                    let new_day = 1 + ((start_day as u64 + 5 + (next_u64() % 18)) % 28) as u8;
                    let mut dd = Vec::new();
                    let d1 = start.add_months(1, Some(start_day));
                    let d2 = d1.add_months(1, Some(start_day));
                    let d3_base = d2.add_months(1, Some(start_day));
                    let d3 = Ymd::new(d3_base.year, d3_base.month, new_day).unwrap();
                    let d3 = if d3 <= d2 { d3.add_months(1, Some(new_day)) } else { d3 };
                    dd.push(d1);
                    dd.push(d2);
                    dd.push(d3);
                    for _ in 4..=12 {
                        let prev = *dd.last().unwrap();
                        dd.push(prev.add_months(1, Some(new_day)));
                    }
                    let ovs: Vec<ServicingDueDateOverride> = dd
                        .iter()
                        .enumerate()
                        .skip(2)
                        .map(|(i, &d)| ServicingDueDateOverride {
                            period: (i + 1) as u32,
                            due_date: d.to_iso(),
                            reason: String::new(),
                        })
                        .collect();
                    (dd, None, ovs)
                } else {
                    // First bill 32..50 days after startDate (> 1 month)
                    let gap_days = 32 + (next_u64() % 19) as i64;
                    let d1 = Ymd::from_epoch_days(start.to_epoch_days() + gap_days);
                    let mut dd = vec![d1];
                    for _ in 2..=12 {
                        let prev = *dd.last().unwrap();
                        dd.push(prev.add_months(1, Some(d1.day)));
                    }
                    let ovs: Vec<ServicingDueDateOverride> = dd
                        .iter()
                        .enumerate()
                        .map(|(i, &d)| ServicingDueDateOverride {
                            period: (i + 1) as u32,
                            due_date: d.to_iso(),
                            reason: String::new(),
                        })
                        .collect();
                    (dd, Some(d1.to_iso()), ovs)
                };

            let mut pay_dates = Vec::new();
            let mut cur_epoch = start.to_epoch_days() + 10;
            for dd in due_dates_ymd.iter().take(8) {
                let target = dd.to_epoch_days() + ((next_u64() % 15) as i64 - 6);
                cur_epoch = cur_epoch.max(target);
                pay_dates.push(Ymd::from_epoch_days(cur_epoch));
                cur_epoch += 1;
            }
            let as_of = Ymd::from_epoch_days(pay_dates.last().unwrap().to_epoch_days() + 12);

            let dsi_r = replay_dsi_loan(&DsiInput {
                start_date: start.to_iso(),
                principal_cents: prin,
                annual_rate_bps: rate_bps,
                convention: DayCountConvention::Actual365,
                rounding_mode: RoundingMode::RoundHalfUp,
                interest_rounding_rule: DsiInterestRoundingRule::WithinBillingPeriod,
                due_day: Some(if mode_idx == 0 { start_day } else { due_dates_ymd[0].day }),
                first_due_date: first_due_opt.clone(),
                due_date_overrides: if mode_idx == 0 { ov_list.clone() } else { Vec::new() },
                payments: pay_dates
                    .iter()
                    .enumerate()
                    .map(|(i, &d)| DsiReceipt {
                        id: format!("P{}", i + 1),
                        date: d.to_iso(),
                        amount_cents: pmt,
                        principal_only: false,
                    })
                    .collect(),
                as_of: Some(as_of.to_iso()),
                ..Default::default()
            })
            .unwrap();

            let mut s_in = base_10k_loan(BillingModel::DailySimpleInterest);
            s_in.id = format!("R62-{}-{}", mode_idx, case_i);
            s_in.start_date = start.to_iso();
            s_in.snapshot_date = as_of.to_iso();
            s_in.principal_cents = prin;
            s_in.annual_rate_bps = rate_bps;
            s_in.annual_rate_pct = None;
            s_in.term_months = 12;
            s_in.contract_payment_cents = Some(pmt);
            s_in.convention = DayCountConvention::Actual365;
            s_in.rounding_mode = RoundingMode::RoundHalfUp;
            s_in.interest_rounding_rule = DsiInterestRoundingRule::WithinBillingPeriod;
            s_in.due_date_overrides = ov_list.clone();
            s_in.deposits = pay_dates
                .iter()
                .enumerate()
                .map(|(i, &d)| ServicingDeposit {
                    id: format!("P{}", i + 1),
                    effective_date: d.to_iso(),
                    amount_cents: pmt,
                    ..Default::default()
                })
                .collect();
            let s_r = evaluate_servicing_loan(&s_in).unwrap();
            assert_eq!(
                s_r.summary.payoff_quote_cents, dsi_r.payoff_as_of_cents,
                "mode={} case={} payoff mismatch",
                mode_idx, case_i
            );
            for (st, tr) in dsi_r.steps.iter().zip(s_r.deposit_traces.iter()) {
                assert_eq!(st.applied_interest_cents, tr.allocated_interest_cents);
                assert_eq!(st.applied_principal_cents, tr.allocated_principal_cents);
            }
            assert_eq!(certify_servicing_loan(&s_in).unwrap().status, "CERTIFIED");

            let mut rep_m = HashMap::new();
            for st in &dsi_r.steps {
                rep_m.insert(
                    st.id.clone(),
                    Posting {
                        fees: 0.0,
                        interest: (st.applied_interest_cents as f64) / 100.0,
                        principal: (st.applied_principal_cents as f64) / 100.0,
                        balance: (st.closing_principal_cents as f64) / 100.0,
                    },
                );
            }
            let vl_r = verify_loan(
                &LoanCase {
                    loan: Loan {
                        id: format!("V62-{}-{}", mode_idx, case_i),
                        loan_amount: (prin as f64) / 100.0,
                        annual_rate_pct: Some((rate_bps as f64) / 100.0),
                        term: 12,
                        start_date: start.to_iso(),
                        billing_model: Some(BillingModel::DailySimpleInterest),
                        convention: Some(DayCountConvention::Actual365),
                        rounding_mode: Some(RoundingMode::RoundHalfUp),
                        interest_rounding_rule: Some(DsiInterestRoundingRule::WithinBillingPeriod),
                        due_day: Some(if mode_idx == 0 { start_day } else { due_dates_ymd[0].day }),
                        first_due_date: first_due_opt,
                        due_date_overrides: if mode_idx == 0 { ov_list } else { Vec::new() },
                        payments: pay_dates
                            .iter()
                            .enumerate()
                            .map(|(i, &d)| LoanPayment {
                                id: format!("P{}", i + 1),
                                date: d.to_iso(),
                                amount: (pmt as f64) / 100.0,
                                principal_only: false,
                            })
                            .collect(),
                        ..Default::default()
                    },
                    reported: rep_m,
                    seed: None,
                },
                &as_of.to_iso(),
            )
            .unwrap();
            assert!(vl_r.first_difference.is_none(), "mode={} case={} verifyLoan diff", mode_idx, case_i);
        }
    }
}

#[test]
fn issue_63_verify_loan_payoff_overpayment_tolerance_and_principal_only() {
    use twinpencils_core::verify::{verify_loan, Loan, LoanCase, LoanPayment, Posting};

    let post = |interest: f64, principal: f64, balance: f64| Posting {
        interest,
        fees: 0.0,
        principal,
        balance,
    };
    let two = vec![
        LoanPayment { id: "P1".into(), date: "2026-02-15".into(), amount: 444.24, principal_only: false },
        LoanPayment { id: "P2".into(), date: "2026-03-15".into(), amount: 444.24, principal_only: false },
    ];
    let mut base_rep = HashMap::new();
    base_rep.insert("P1".into(), post(50.96, 393.28, 4606.72));
    base_rep.insert("P2".into(), post(42.41, 401.83, 4204.89));

    // 1. Payoff tolerance (-1c, 0c, +1c pass; +2c flags P3 difference, NEVER throws!)
    for (cents, expect_diff) in [(-1i64, false), (0, false), (1, false), (2, true)] {
        let mut pmts = two.clone();
        pmts.push(LoanPayment {
            id: "P3".into(),
            date: "2026-04-02".into(),
            amount: ((422_977 + cents) as f64) / 100.0,
            principal_only: false,
        });
        let mut rep = base_rep.clone();
        rep.insert("P3".into(), post(((2488 + cents) as f64) / 100.0, 4204.89, 0.0));
        let res = verify_loan(
            &LoanCase {
                loan: Loan {
                    id: "A".into(),
                    loan_amount: 5000.0,
                    annual_interest_rate: 0.12,
                    term: 12,
                    start_date: "2026-01-15".into(),
                    billing_model: Some(BillingModel::DailySimpleInterest),
                    convention: Some(DayCountConvention::Actual365),
                    rounding_mode: Some(RoundingMode::RoundHalfUp),
                    tolerance_cents: Some(1),
                    payments: pmts,
                    ..Default::default()
                },
                reported: rep,
                seed: None,
            },
            "2026-04-10",
        )
        .unwrap();
        if expect_diff {
            assert_eq!(res.first_difference.as_ref().map(|d| d.id.as_str()), Some("P3"));
        } else {
            assert!(res.first_difference.is_none(), "cents={} should pass within tolerance", cents);
        }
    }

    // 1b. MONTHLY_ON_BALANCE payoff 1c over tolerance also passes without throwing (+2c flags diff)
    for (cents, expect_diff) in [(1i64, false), (2, true)] {
        // $5,000 at 12% from 2026-01-15, P1 2026-02-15 ($444.24 -> int $50.00, prin $394.24, bal $4,605.76)
        // Payoff on 2026-03-02 (15d on ACTUAL_365 contract day count, #216: 4605.76 * 0.12 * 15 / 365 = 22.71 -> exact payoff 4628.47)
        let mut rep = HashMap::new();
        rep.insert("P1".into(), post(50.0, 394.24, 4605.76));
        rep.insert("P2".into(), post(((2271 + cents) as f64) / 100.0, 4605.76, 0.0));
        let res = verify_loan(
            &LoanCase {
                loan: Loan {
                    id: "MOB-PO".into(),
                    loan_amount: 5000.0,
                    annual_interest_rate: 0.12,
                    term: 12,
                    start_date: "2026-01-15".into(),
                    billing_model: Some(BillingModel::MonthlyOnBalance),
                    convention: Some(DayCountConvention::Actual365),
                    rounding_mode: Some(RoundingMode::RoundHalfUp),
                    tolerance_cents: Some(1),
                    payments: vec![
                        LoanPayment { id: "P1".into(), date: "2026-02-15".into(), amount: 444.24, principal_only: false },
                        LoanPayment {
                            id: "P2".into(),
                            date: "2026-03-02".into(),
                            amount: ((462_847 + cents) as f64) / 100.0,
                            principal_only: false,
                        },
                    ],
                    ..Default::default()
                },
                reported: rep,
                seed: None,
            },
            "2026-03-10",
        )
        .unwrap();
        assert_eq!(res.first_difference.is_some(), expect_diff);
    }

    // 2. Principal-only payment ($500 on Feb 20) passes on DSI (exact table from #63)
    let mut extra_rep = HashMap::new();
    extra_rep.insert("P1".into(), post(50.96, 393.28, 4606.72));
    extra_rep.insert("X".into(), post(0.0, 500.0, 4106.72));
    extra_rep.insert("P2".into(), post(38.62, 405.62, 3701.10));
    let res_x = verify_loan(
        &LoanCase {
            loan: Loan {
                id: "A".into(),
                loan_amount: 5000.0,
                annual_interest_rate: 0.12,
                term: 12,
                start_date: "2026-01-15".into(),
                billing_model: Some(BillingModel::DailySimpleInterest),
                convention: Some(DayCountConvention::Actual365),
                rounding_mode: Some(RoundingMode::RoundHalfUp),
                tolerance_cents: Some(1),
                payments: vec![
                    two[0].clone(),
                    LoanPayment { id: "X".into(), date: "2026-02-20".into(), amount: 500.0, principal_only: true },
                    two[1].clone(),
                ],
                ..Default::default()
            },
            reported: extra_rep,
            seed: None,
        },
        "2026-04-10",
    )
    .unwrap();
    assert!(res_x.first_difference.is_none());

    // 2b. Principal-only payment also works cleanly on MONTHLY_ON_BALANCE and AMORTIZED
    for model in [BillingModel::MonthlyOnBalance, BillingModel::Amortized] {
        let mut rep = HashMap::new();
        rep.insert("P1".into(), post(50.0, 394.24, 4605.76));
        rep.insert("X".into(), post(0.0, 500.0, 4105.76));
        let res_m = verify_loan(
            &LoanCase {
                loan: Loan {
                    id: "PO-M".into(),
                    loan_amount: 5000.0,
                    annual_interest_rate: 0.12,
                    term: 12,
                    start_date: "2026-01-15".into(),
                    billing_model: Some(model),
                    convention: Some(DayCountConvention::Thirty360),
                    rounding_mode: Some(RoundingMode::RoundHalfUp),
                    payments: vec![
                        LoanPayment { id: "P1".into(), date: "2026-02-15".into(), amount: 444.24, principal_only: false },
                        LoanPayment { id: "X".into(), date: "2026-02-20".into(), amount: 500.0, principal_only: true },
                    ],
                    ..Default::default()
                },
                reported: rep,
                seed: None,
            },
            "2026-03-01",
        )
        .unwrap();
        assert!(res_m.first_difference.is_none(), "principalOnly failed for {:?}", model);
    }
}
