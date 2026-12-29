//! Consolidated regression, adversarial, and security suite for Issues #292–#299.

use twinpencils_core::calendar::DayCountConvention;
use twinpencils_core::formal_proofs::certify_servicing_loan;
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{
    evaluate_servicing_loan, AddToPrincipalAmount, AllocationStrategy, BillingModel, DatedFeeKind,
    LateFeeCalcMode, ModifyPastDueBillsRule, ModifyUnpaidInterestRule, RateChangePaymentRule,
    ServicingBalanceMod, ServicingChange, ServicingDatedFee, ServicingDeposit,
    ServicingDueDateOverride, ServicingInterestAdjustment, ServicingLateFeeCalculation,
    ServicingLateFeeRule, ServicingLoanInput, ServicingOpeningState, ServicingPaymentOverride,
    SetAsideDueOn, SkipInterestRule, TermChangePaymentRule, WaterfallScope,
};

const DUE: [&str; 12] = [
    "2026-02-01",
    "2026-03-01",
    "2026-04-01",
    "2026-05-01",
    "2026-06-01",
    "2026-07-01",
    "2026-08-01",
    "2026-09-01",
    "2026-10-01",
    "2026-11-01",
    "2026-12-01",
    "2027-01-01",
];

fn base_loan(model: BillingModel) -> ServicingLoanInput {
    ServicingLoanInput {
        id: "L".into(),
        name: "L".into(),
        start_date: "2026-01-01".into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1200,
        annual_rate_pct: Some(12.0),
        term_months: 12,
        billing_model: model,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfUp,
        allocation_strategy: AllocationStrategy::Fifo,
        early_payment_window_days: Some(0),
        ..Default::default()
    }
}

fn dep(id: &str, date: &str, amount_cents: i64) -> ServicingDeposit {
    ServicingDeposit {
        id: id.into(),
        effective_date: date.into(),
        amount_cents,
        ..Default::default()
    }
}

fn paid(dates: &[&str], amount_cents: i64) -> Vec<ServicingDeposit> {
    dates
        .iter()
        .enumerate()
        .map(|(i, d)| dep(&format!("P{:02}", i + 1), d, amount_cents))
        .collect()
}

fn run(loan: &ServicingLoanInput, snap: &str) -> twinpencils_core::servicing::ServicingEvaluationReport {
    let mut inp = loan.clone();
    inp.snapshot_date = snap.into();
    evaluate_servicing_loan(&inp).expect("evaluate_servicing_loan must succeed")
}

fn certified(loan: &ServicingLoanInput, snap: &str) {
    let mut inp = loan.clone();
    inp.snapshot_date = snap.into();
    let cert = certify_servicing_loan(&inp).expect("certify_servicing_loan must succeed");
    assert_eq!(cert.invariants.len(), 7);
    assert_eq!(
        cert.status,
        "CERTIFIED",
        "snapshot {snap} failed: {:?}",
        cert.invariants
            .iter()
            .filter(|i| !i.passed)
            .map(|i| (&i.id, &i.detail))
            .collect::<Vec<_>>()
    );
}

fn change_id(c: &ServicingChange) -> &str {
    match c {
        ServicingChange::Skip { id, .. }
        | ServicingChange::DueDate { id, .. }
        | ServicingChange::Payment { id, .. }
        | ServicingChange::Rate { id, .. }
        | ServicingChange::Term { id, .. }
        | ServicingChange::AccrualSuspend { id, .. }
        | ServicingChange::AccrualResume { id, .. }
        | ServicingChange::Forgive { id, .. }
        | ServicingChange::ReAge { id, .. }
        | ServicingChange::Cancel { id, .. }
        | ServicingChange::AddToPrincipal { id, .. }
        | ServicingChange::SetAside { id, .. }
        | ServicingChange::Modify { id, .. }
        | ServicingChange::Frequency { id, .. } => id.as_str(),
    }
}

fn change_eff(c: &ServicingChange) -> &str {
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

fn handed_over(loan: &ServicingLoanInput, day: &str) -> ServicingLoanInput {
    let opening = run(loan, day).closing_snapshot;
    let mut next = loan.clone();
    next.start_date = day.into();
    next.principal_cents = opening.principal_cents;
    next.term_months = opening.payments_left;
    next.contract_payment_cents = opening.regular_payment_cents;
    if let Some(freq) = opening.payment_frequency {
        next.payment_frequency = freq;
    }
    next.deposits.retain(|d| d.effective_date.as_str() > day);
    next.changes.retain(|c| change_eff(c) > day);
    next.fees.retain(|f| f.effective_date.as_str() > day);
    next.interest_adjustments
        .retain(|a| a.effective_date.as_str() > day);
    next.balance_modifications
        .retain(|m| m.effective_date.as_str() > day);
    next.opening = Some(opening);
    next
}

#[test]
fn issue_292_zero_principal_set_aside_handoff_preserves_past_due() {
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        let mut loan = base_loan(model);
        loan.contract_payment_cents = Some(120_000);
        loan.changes.push(ServicingChange::SetAside {
            id: "SA".into(),
            effective_date: "2026-02-10".into(),
            entered_date: None,
            principal_cents: 60_000,
            interest_cents: 0,
            due_on: SetAsideDueOn::LastBill,
            reason: String::new(),
        });
        loan.deposits = paid(&DUE[..8], 120_000);
        let one = run(&loan, "2026-11-20");
        let two_in = handed_over(&loan, "2026-10-20");
        assert_eq!(two_in.opening.as_ref().unwrap().set_aside_cents, 60_000);
        let two = run(&two_in, "2026-11-20");
        certified(&loan, "2026-10-20");
        certified(&two_in, "2026-11-20");
        assert_eq!(
            two.summary.total_past_due_cents, one.summary.total_past_due_cents,
            "model={model:?} Oct 20 handoff -> Nov 20 past due mismatch"
        );
        assert_eq!(
            two.summary.payoff_quote_cents, one.summary.payoff_quote_cents,
            "model={model:?} Oct 20 handoff -> Nov 20 payoff mismatch"
        );
    }
}

#[test]
fn issue_293_anti_pyramiding_handoff_and_security_guards() {
    let mut loan = base_loan(BillingModel::DailySimpleInterest);
    loan.fees_count_toward_delinquency = true;
    loan.late_fee_rule = Some(ServicingLateFeeRule {
        grace_days: 10,
        extend_grace_to_business_day: false,
        holiday_calendar: None,
        custom_holidays: Vec::new(),
        calculation: ServicingLateFeeCalculation {
            mode: LateFeeCalcMode::FlatCents,
            flat_cents: Some(1_500),
            ..Default::default()
        },
        max_occurrences_per_period: 1,
        anti_pyramiding: true,
        apply_to_loan: true,
        assess_on_skipped: false,
        assess_while_suspended: false,
    });
    loan.deposits = vec![
        dep("P1", "2026-02-15", 88_849),
        dep("P2", "2026-03-01", 88_849),
        dep("P3", "2026-04-01", 88_849),
    ];
    let rep_mar15 = run(&loan, "2026-03-15");
    assert!(
        rep_mar15.closing_snapshot.without_late_fees.is_some(),
        "closingSnapshot.withoutLateFees must be populated when late fee applied"
    );
    let next = handed_over(&loan, "2026-03-15");
    let two_apr15 = run(&next, "2026-04-15");
    let one_apr15 = run(&loan, "2026-04-15");
    assert_eq!(two_apr15.late_fees.len(), 0);
    assert_eq!(two_apr15.highlights.days_past_due, one_apr15.highlights.days_past_due);
    certified(&next, "2026-04-15");

    // Security/DoS guard: nested `opening.withoutLateFees` must fail closed.
    let mut nested = next.clone();
    let inner = ServicingOpeningState {
        as_of: "2026-03-15".into(),
        principal_cents: 100_000,
        next_due_date: "2026-04-01".into(),
        payments_left: 9,
        ..Default::default()
    };
    let mut outer = next.opening.as_ref().unwrap().clone();
    outer.without_late_fees = Some(Box::new(ServicingOpeningState {
        without_late_fees: Some(Box::new(inner)),
        ..outer.clone()
    }));
    nested.opening = Some(outer);
    nested.snapshot_date = "2026-04-15".into();
    let err = evaluate_servicing_loan(&nested).unwrap_err();
    assert!(err.contains("must not be nested"), "unexpected err: {err}");

    // Validation guard: mismatched `withoutLateFees.asOf` must fail closed.
    let mut bad_date = next.clone();
    let mut op = bad_date.opening.unwrap().clone();
    op.without_late_fees.as_mut().unwrap().as_of = "2026-03-14".into();
    bad_date.opening = Some(op);
    bad_date.snapshot_date = "2026-04-15".into();
    let err2 = evaluate_servicing_loan(&bad_date).unwrap_err();
    assert!(err2.contains("same day as opening.asOf"), "unexpected err2: {err2}");

    // Edge case: paid-off `withoutLateFees` handoff must succeed without error.
    let mut paid_off_wlf = base_loan(BillingModel::DailySimpleInterest);
    paid_off_wlf.start_date = "2026-03-15".into();
    paid_off_wlf.snapshot_date = "2026-04-15".into();
    paid_off_wlf.principal_cents = 1_500;
    paid_off_wlf.term_months = 1;
    paid_off_wlf.late_fee_rule = loan.late_fee_rule.clone();
    paid_off_wlf.opening = Some(ServicingOpeningState {
        as_of: "2026-03-15".into(),
        principal_cents: 1_500,
        next_due_date: "2026-04-01".into(),
        payments_left: 1,
        without_late_fees: Some(Box::new(ServicingOpeningState {
            as_of: "2026-03-15".into(),
            principal_cents: 0,
            next_due_date: String::new(),
            payments_left: 0,
            ..Default::default()
        })),
        ..Default::default()
    });
    let rep_po = evaluate_servicing_loan(&paid_off_wlf).expect("paid-off withoutLateFees must work");
    assert!(rep_po.closing_snapshot.without_late_fees.is_some());
}

#[test]
fn issue_294_all_remaining_skipped_no_underflow_and_recalc_stability() {
    // Recalculate payment then SKIP/TERM KEEP must not change unrelated bill payments.
    let mut loan = base_loan(BillingModel::Amortized);
    loan.deposits = paid(&DUE[..3], 88_849);
    loan.changes = vec![ServicingChange::Rate {
        id: "R1".into(),
        effective_date: "2026-05-10".into(),
        entered_date: None,
        annual_rate_bps: 600,
        annual_rate_pct: Some(6.0),
        payment: RateChangePaymentRule::Recalculate,
        first_due_date: None,
        until: None,
        ignore_floor: false,
        ignore_cap: false,
    }];
    let base_rep = run(&loan, "2026-06-15");
    let mut with_term_keep = loan.clone();
    with_term_keep.changes.push(ServicingChange::Term {
        id: "T1".into(),
        effective_date: "2026-05-15".into(),
        entered_date: None,
        add_payments: 3,
        payment: TermChangePaymentRule::Keep,
        first_due_date: None,
    });
    let after_rep = run(&with_term_keep, "2026-06-15");
    assert_eq!(after_rep.bills[5].total_due_cents, base_rep.bills[5].total_due_cents);
    certified(&with_term_keep, "2026-06-15");

    // Adversarial underflow check: skipping every remaining period before last + RATE recalc must not panic.
    let mut adv = base_loan(BillingModel::Amortized);
    adv.term_months = 3;
    adv.changes = vec![
        ServicingChange::Skip {
            id: "S1".into(),
            effective_date: "2026-01-05".into(),
            entered_date: None,
            due_date: "2026-02-01".into(),
            interest: SkipInterestRule::NextPayments,
            extend_term: false,
        },
        ServicingChange::Skip {
            id: "S2".into(),
            effective_date: "2026-01-05".into(),
            entered_date: None,
            due_date: "2026-03-01".into(),
            interest: SkipInterestRule::NextPayments,
            extend_term: false,
        },
        ServicingChange::Rate {
            id: "R".into(),
            effective_date: "2026-02-02".into(),
            entered_date: None,
            annual_rate_bps: 600,
            annual_rate_pct: Some(6.0),
            payment: RateChangePaymentRule::Recalculate,
            first_due_date: None,
            until: None,
            ignore_floor: false,
            ignore_cap: false,
        },
    ];
    let _ = run(&adv, "2026-04-01");
}

#[test]
fn issue_295_no_zero_payment_pending_change_and_replaced_payment_dropped() {
    let mut loan = base_loan(BillingModel::DailySimpleInterest);
    loan.deposits = paid(&DUE[..3], 88_849);
    loan.changes = vec![
        ServicingChange::Payment {
            id: "P1".into(),
            effective_date: "2026-05-01".into(),
            entered_date: None,
            payment_cents: 50_000,
            first_due_date: "2026-06-01".into(),
            last_due_date: None,
        },
        ServicingChange::Term {
            id: "T1".into(),
            effective_date: "2026-05-10".into(),
            entered_date: None,
            add_payments: 3,
            payment: TermChangePaymentRule::Recalculate,
            first_due_date: None,
        },
    ];
    let rep = run(&loan, "2026-05-15");
    assert!(
        !rep.closing_snapshot
            .pending_changes
            .iter()
            .any(|c| change_id(c) == "P1"),
        "replaced open-ended PAYMENT P1 must not remain in pendingChanges"
    );
    for pc in &rep.closing_snapshot.pending_changes {
        if let ServicingChange::Payment { payment_cents, .. } = pc {
            assert!(*payment_cents > 0, "pending PAYMENT must have paymentCents > 0");
        }
    }
    certified(&loan, "2026-05-15");
}

#[test]
fn issue_296_mob_set_aside_last_bill_includes_interest() {
    let mut loan = base_loan(BillingModel::MonthlyOnBalance);
    loan.changes.push(ServicingChange::SetAside {
        id: "SA".into(),
        effective_date: "2026-02-10".into(),
        entered_date: None,
        principal_cents: 60_000,
        interest_cents: 0,
        due_on: SetAsideDueOn::LastBill,
        reason: String::new(),
    });
    loan.deposits = paid(&DUE[..10], 88_849);
    let rep = run(&loan, "2026-11-15");
    certified(&loan, "2026-11-15");
    let open_sum: i64 = rep.bills.iter().map(|b| b.remaining_due_cents).sum();
    assert!(open_sum > 0);
}

#[test]
fn issue_297_same_day_split_matches_single_payment() {
    let mut single = base_loan(BillingModel::Amortized);
    single.fees.push(ServicingDatedFee {
        id: "F1".into(),
        effective_date: "2026-02-12".into(),
        amount_cents: 1_500,
        kind: DatedFeeKind::Late,
        ..Default::default()
    });
    let mut split = single.clone();
    single.deposits = vec![dep("ONE", "2026-02-15", 88_849)];
    split.deposits = vec![
        dep("A", "2026-02-15", 44_425),
        dep("B", "2026-02-15", 44_424),
    ];
    let r1 = run(&single, "2026-03-01");
    let r2 = run(&split, "2026-03-01");
    assert_eq!(r2.summary.payoff_quote_cents, r1.summary.payoff_quote_cents);
    assert_eq!(r2.highlights.days_past_due, r1.highlights.days_past_due);
}

#[test]
fn issue_298_items_3_to_13_and_q1_warning() {
    // 298.3: AMORTIZED + ALL_DUE_BILLS post-maturity DPD matches DSI/MOB (307).
    let dpds: Vec<i64> = [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ]
    .into_iter()
    .map(|m| {
        let mut l = base_loan(m);
        l.waterfall_scope = Some(WaterfallScope::AllDueBills);
        l.deposits = paid(&["2027-01-02"], 88_849);
        run(&l, "2027-01-02").highlights.days_past_due
    })
    .collect();
    assert_eq!(dpds, vec![307, 307, 307]);

    // 298.4: AMORTIZED late fee split payoff closes at $0.00.
    let mut l4 = base_loan(BillingModel::Amortized);
    l4.principal_cents = 60_000;
    l4.term_months = 6;
    l4.start_date = "2026-01-21".into();
    l4.convention = DayCountConvention::Actual365;
    l4.contract_payment_cents = Some(16_056);
    l4.late_fee_rule = Some(ServicingLateFeeRule {
        grace_days: 10,
        extend_grace_to_business_day: false,
        holiday_calendar: None,
        custom_holidays: Vec::new(),
        calculation: ServicingLateFeeCalculation {
            mode: LateFeeCalcMode::PercentOfUnpaid,
            rate_bps: Some(500),
            ..Default::default()
        },
        max_occurrences_per_period: 1,
        anti_pyramiding: true,
        apply_to_loan: true,
        assess_on_skipped: false,
        assess_while_suspended: false,
    });
    assert_eq!(run(&l4, "2026-05-25").summary.payoff_quote_cents, 63_856);
    l4.deposits = vec![dep("A", "2026-05-25", 31_928), dep("B", "2026-05-25", 31_928)];
    assert_eq!(run(&l4, "2026-05-25").summary.payoff_quote_cents, 0);

    // 298.6: parts of last bill add up on both Jan 1 and Jan 2.
    for m in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        let mut l6 = base_loan(m);
        let mut ds = paid(&DUE[..11], 88_849);
        let mut extra = dep("EXTRA", "2026-07-10", 10_000);
        extra.apply_to = vec!["PRINCIPAL".into()];
        ds.push(extra);
        l6.deposits = ds;
        for day in ["2027-01-01", "2027-01-02"] {
            let b = run(&l6, day).bills.last().unwrap().clone();
            assert_eq!(
                b.scheduled_interest_cents + b.scheduled_principal_cents,
                b.total_due_cents,
                "model={m:?} day={day}"
            );
        }
    }

    // 298.7: AMORTIZED interest credit + post-maturity payment certifies cleanly.
    let mut l7 = base_loan(BillingModel::Amortized);
    l7.principal_cents = 100_000;
    l7.term_months = 4;
    l7.start_date = "2027-01-26".into();
    l7.convention = DayCountConvention::Actual365;
    l7.interest_adjustments.push(ServicingInterestAdjustment {
        id: "CREDIT".into(),
        effective_date: "2027-02-28".into(),
        amount_cents: -1_000,
        ..Default::default()
    });
    l7.deposits = vec![dep("P", "2027-05-30", 25_619)];
    assert_eq!(run(&l7, "2027-05-30").summary.payoff_quote_cents, 75_990);
    certified(&l7, "2027-05-30");

    // 298.9: AMORTIZED SKIP AT_END (both extend_term true and false) / MODIFY + near-payoff next day certifies cleanly.
    for ch in [
        ServicingChange::Skip {
            id: "C".into(),
            effective_date: "2026-08-01".into(),
            entered_date: None,
            due_date: "2026-09-01".into(),
            interest: SkipInterestRule::AtEnd,
            extend_term: true,
        },
        ServicingChange::Skip {
            id: "C".into(),
            effective_date: "2026-08-01".into(),
            entered_date: None,
            due_date: "2026-09-01".into(),
            interest: SkipInterestRule::AtEnd,
            extend_term: false,
        },
        ServicingChange::Modify {
            id: "C".into(),
            effective_date: "2026-08-01".into(),
            entered_date: None,
            first_due_date: "2026-09-01".into(),
            annual_rate_bps: Some(1200),
            annual_rate_pct: Some(12.0),
            payments: Some(6),
            payment_cents: Some(88_849),
            unpaid_interest: ModifyUnpaidInterestRule::Keep,
            past_due_bills: ModifyPastDueBillsRule::Keep,
            set_aside_cents: None,
            ignore_floor: false,
            ignore_cap: false,
            reason: String::new(),
        },
    ] {
        let mut s = base_loan(BillingModel::Amortized);
        s.changes.push(ch);
        s.deposits = paid(&DUE[..6], 88_849);
        let q = run(&s, "2026-08-02").summary.payoff_quote_cents;
        s.deposits.push(dep("MOST", "2026-08-02", q - 5_000));
        assert_eq!(run(&s, "2026-08-02").summary.payoff_quote_cents, 5_000);
        certified(&s, "2026-08-02");
    }

    // 298.13: paymentOverrides & dueDateOverrides share 1-based future-bill indexing under opening,
    // and out-of-range periods emit structured warnings.
    let mut ov = base_loan(BillingModel::DailySimpleInterest);
    ov.deposits = paid(&DUE[..1], 88_849);
    let mut next_ov = handed_over(&ov, "2026-04-10");
    next_ov.payment_overrides.push(ServicingPaymentOverride {
        period: 1,
        payment_cents: 77_777,
        reason: String::new(),
        planned_at_origination: false,
    });
    next_ov.payment_overrides.push(ServicingPaymentOverride {
        period: 99,
        payment_cents: 55_555,
        reason: String::new(),
        planned_at_origination: false,
    });
    next_ov.due_date_overrides.push(ServicingDueDateOverride {
        period: 1,
        due_date: "2026-05-05".into(),
        reason: String::new(),
    });
    next_ov.due_date_overrides.push(ServicingDueDateOverride {
        period: 99,
        due_date: "2030-01-01".into(),
        reason: String::new(),
    });
    let rep_ov = run(&next_ov, "2026-06-01");
    let may_bill = rep_ov
        .bills
        .iter()
        .find(|b| b.due_date == "2026-05-05")
        .expect("dueDateOverrides period 1 should move May 1 to May 5");
    assert_eq!(may_bill.total_due_cents, 77_777);
    assert!(rep_ov
        .warnings
        .iter()
        .any(|w| w.code == "UNUSED_PAYMENT_OVERRIDE"));
    assert!(rep_ov
        .warnings
        .iter()
        .any(|w| w.code == "UNUSED_DUE_DATE_OVERRIDE"));

    // 298 Q1: ADD_TO_PRINCIPAL_CAPPED warning when explicit numeric interestCents exceeds available.
    for m in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        let mut q1 = base_loan(m);
        q1.deposits = paid(&DUE[..11], 88_849);
        q1.changes.push(ServicingChange::AddToPrincipal {
            id: "CAP".into(),
            effective_date: "2027-02-20".into(),
            entered_date: None,
            interest_cents: Some(AddToPrincipalAmount::Cents(5_000)),
            fees_cents: None,
            reason: String::new(),
        });
        let rep_q1 = run(&q1, "2027-02-20");
        assert!(
            rep_q1
                .warnings
                .iter()
                .any(|w| w.code == "ADD_TO_PRINCIPAL_CAPPED"),
            "model={m:?} should emit ADD_TO_PRINCIPAL_CAPPED"
        );
    }
}

#[test]
fn issue_299_mob_catchup_in_window_keeps_next_bill_and_post_maturity_advance_ok() {
    let mut loan = base_loan(BillingModel::MonthlyOnBalance);
    loan.early_payment_window_days = Some(15);
    loan.contract_payment_cents = Some(120_000);
    loan.deposits = vec![
        dep("P1", "2026-02-01", 120_000),
        dep("P2", "2026-03-01", 120_000),
        dep("P3", "2026-04-01", 120_000),
        dep("P4", "2026-05-01", 120_000),
        dep("CATCHUP", "2026-12-22", 571_463),
    ];
    let rep = run(&loan, "2026-12-23");
    assert_eq!(rep.closing_snapshot.payments_left, 1);
    assert_eq!(rep.closing_snapshot.next_due_date, "2027-01-01");
    certified(&loan, "2026-12-23");

    // Post-maturity advance (no future bills exist) must still certify cleanly with paymentsLeft == 0.
    let mut pm = base_loan(BillingModel::DailySimpleInterest);
    pm.deposits = paid(&DUE, 88_849);
    pm.balance_modifications.push(ServicingBalanceMod {
        id: "ADV".into(),
        effective_date: "2027-01-20".into(),
        entered_date: None,
        amount_cents: 10_000,
        planned_at_origination: false,
        reason: String::new(),
    });
    let pm_rep = run(&pm, "2027-02-10");
    assert_eq!(pm_rep.closing_snapshot.payments_left, 0);
    certified(&pm, "2027-02-10");
}

#[test]
fn issue_298_items_5_8_10_12_and_292_case_b_past_due() {
    use twinpencils_core::servicing::{RefundMode, ServicingRefund};

    // #292 Case B AMORTIZED: $50 extra to principal on June 10, last 3 bills missed ->
    // 264108 owed, 264108 past due, 92 days late (both one run and handed over on Feb 1).
    let mut b_loan = base_loan(BillingModel::Amortized);
    b_loan.deposits = paid(&DUE[..9], 88_849);
    let mut extra = dep("EXTRA", "2026-06-10", 5_000);
    extra.apply_to = vec!["PRINCIPAL".into()];
    b_loan.deposits.push(extra);
    let b_one = run(&b_loan, "2027-02-01");
    assert_eq!(b_one.summary.payoff_quote_cents, 264_108);
    assert_eq!(b_one.summary.total_past_due_cents, 264_108);
    assert_eq!(b_one.highlights.days_past_due, 92);
    let b_hand = run(&handed_over(&b_loan, "2027-02-01"), "2027-02-01");
    assert_eq!(b_hand.summary.total_past_due_cents, 264_108);
    certified(&b_loan, "2027-02-01");

    // #298.5: DSI/MOB paid off Mar 20, $5,000 CASH_REFUND May 10, then RE_AGE or TERM +3 KEEP.
    for m in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
    ] {
        for ch in [
            ServicingChange::ReAge {
                id: "C".into(),
                effective_date: "2026-05-25".into(),
                entered_date: None,
                move_missed_to_end: true,
                reason: String::new(),
            },
            ServicingChange::Term {
                id: "C".into(),
                effective_date: "2026-05-25".into(),
                entered_date: None,
                add_payments: 3,
                payment: TermChangePaymentRule::Keep,
                first_due_date: None,
            },
        ] {
            let mut l5 = base_loan(m);
            l5.deposits = paid(&DUE[..2], 88_849);
            let q = run(&l5, "2026-03-20").summary.payoff_quote_cents;
            let mut all = dep("ALL", "2026-03-20", q);
            all.refunds.push(ServicingRefund {
                id: "BACK".into(),
                effective_date: "2026-05-10".into(),
                entered_date: None,
                amount_cents: 500_000,
                reason: String::new(),
                mode: RefundMode::CashRefund,
            });
            l5.deposits.push(all);
            l5.changes.push(ch);
            let r5 = run(&l5, "2026-05-26");
            let next_open = r5.bills.iter().find(|b| b.remaining_due_cents > 0).unwrap();
            assert_eq!(next_open.due_date, "2026-07-01");
            assert_eq!(next_open.remaining_due_cents, 8_552);
            certified(&l5, "2026-05-26");
        }
    }

    // #298.8: AMORTIZED agreed payment + late fee + one payment on Jun 19 certifies cleanly.
    let mut l8 = base_loan(BillingModel::Amortized);
    l8.principal_cents = 100_000;
    l8.term_months = 6;
    l8.start_date = "2027-01-19".into();
    l8.convention = DayCountConvention::Actual365;
    l8.contract_payment_cents = Some(25_726);
    l8.late_fee_rule = Some(ServicingLateFeeRule {
        grace_days: 5,
        extend_grace_to_business_day: false,
        holiday_calendar: None,
        custom_holidays: Vec::new(),
        calculation: ServicingLateFeeCalculation {
            mode: LateFeeCalcMode::FlatCents,
            flat_cents: Some(1_500),
            ..Default::default()
        },
        max_occurrences_per_period: 1,
        anti_pyramiding: true,
        apply_to_loan: true,
        assess_on_skipped: false,
        assess_while_suspended: false,
    });
    l8.deposits = vec![dep("P", "2027-06-19", 25_726)];
    certified(&l8, "2027-06-20");

    // #298.10: DSI/MOB agreed payments over, all principal paid, residual interest billed.
    for m in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
    ] {
        let mut l10 = base_loan(m);
        l10.term_months = 24;
        l10.contract_payment_cents = Some(88_849);
        l10.deposits = DUE
            .iter()
            .enumerate()
            .map(|(i, d)| dep(&format!("P{:02}", i + 1), &format!("{}11", &d[..8]), 88_849))
            .collect();
        let rem_p = run(&l10, "2027-02-10").summary.remaining_principal_cents;
        let mut rest = dep("REST", "2027-02-10", rem_p);
        rest.apply_to = vec!["PRINCIPAL".into()];
        l10.deposits.push(rest);
        let r10 = run(&l10, "2027-02-10");
        let asked: i64 = r10.bills.iter().map(|b| b.remaining_due_cents).sum();
        assert!(r10.summary.payoff_quote_cents > 0);
        assert_eq!(asked, r10.summary.payoff_quote_cents);
        certified(&l10, "2027-02-10");
    }

    // #298.12: MOB SKIP extend_term + TERM +6 before handoff keeps final 3 bills identical.
    let mut l12 = base_loan(BillingModel::MonthlyOnBalance);
    l12.contract_payment_cents = Some(88_849);
    l12.deposits = paid(&DUE[..3], 88_849);
    l12.deposits.push(dep("AHEAD", "2026-05-01", 200_000));
    l12.changes = vec![
        ServicingChange::Skip {
            id: "S".into(),
            effective_date: "2026-05-06".into(),
            entered_date: None,
            due_date: "2026-07-01".into(),
            interest: SkipInterestRule::NextPayments,
            extend_term: true,
        },
        ServicingChange::Term {
            id: "T".into(),
            effective_date: "2026-05-10".into(),
            entered_date: None,
            add_payments: 6,
            payment: TermChangePaymentRule::Recalculate,
            first_due_date: None,
        },
    ];
    let r12_one = run(&l12, "2026-06-15");
    let r12_hand = run(&handed_over(&l12, "2026-06-15"), "2026-06-15");
    let last3 = |r: &twinpencils_core::servicing::ServicingEvaluationReport| -> Vec<(String, i64)> {
        let len = r.bills.len();
        r.bills[len - 3..]
            .iter()
            .map(|b| (b.due_date.clone(), b.total_due_cents))
            .collect()
    };
    assert_eq!(last3(&r12_hand), last3(&r12_one));
    certified(&l12, "2026-06-15");
}

#[test]
fn self_discovered_mob_icma_modify_then_suspend_handoff_preserves_stub_interest() {
    let mut loan = base_loan(BillingModel::MonthlyOnBalance);
    loan.start_date = "2025-04-10".into();
    loan.principal_cents = 1_600_000;
    loan.annual_rate_bps = 1960;
    loan.annual_rate_pct = Some(19.6);
    loan.term_months = 9;
    loan.convention = DayCountConvention::ActualActualIcma;
    loan.contract_payment_cents = Some(192_610);
    loan.changes = vec![
        ServicingChange::Modify {
            id: "m1".into(),
            effective_date: "2025-07-21".into(),
            entered_date: None,
            first_due_date: "2025-08-10".into(),
            annual_rate_bps: None,
            annual_rate_pct: None,
            payments: Some(10),
            payment_cents: None,
            unpaid_interest: ModifyUnpaidInterestRule::Keep,
            past_due_bills: ModifyPastDueBillsRule::Keep,
            set_aside_cents: None,
            ignore_floor: false,
            ignore_cap: false,
            reason: String::new(),
        },
        ServicingChange::AccrualSuspend {
            id: "s".into(),
            effective_date: "2025-07-23".into(),
            entered_date: None,
            reason: String::new(),
        },
        ServicingChange::AccrualResume {
            id: "r".into(),
            effective_date: "2025-07-28".into(),
            entered_date: None,
            reason: String::new(),
        },
    ];
    for cut in ["2025-07-23", "2025-07-25"] {
        let hand = handed_over(&loan, cut);
        for seen in ["2025-07-23", "2025-07-25", "2025-08-10", "2025-09-19"] {
            if seen < cut {
                continue;
            }
            let one = run(&loan, seen);
            let two = run(&hand, seen);
            assert_eq!(
                two.summary.payoff_quote_cents, one.summary.payoff_quote_cents,
                "cut={cut} seen={seen} payoff drift"
            );
            assert_eq!(
                two.summary.remaining_principal_cents, one.summary.remaining_principal_cents,
                "cut={cut} seen={seen} principal drift"
            );
            certified(&hand, seen);
        }
    }
}
