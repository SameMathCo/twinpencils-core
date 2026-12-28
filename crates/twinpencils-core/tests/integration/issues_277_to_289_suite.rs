//! Regression & invariant suite for Issues #277–#289.

use twinpencils_core::calendar::DayCountConvention;
use twinpencils_core::formal_proofs::certify_servicing_loan;
use twinpencils_core::mortgage::{
    certify_mortgage_servicing, evaluate_arm_schedule, ArmIndexObservation, ArmScheduleInput,
    MortgageCertificationInput,
};
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{
    evaluate_servicing_loan, AllocationStrategy, BillingModel, DatedFeeKind,
    LateFeeCalcMode, ModifyPastDueBillsRule, ModifyUnpaidInterestRule,
    PartialMonthRule, PaymentFrequency, RateChangePaymentRule, RefundMode, ServicingBalanceMod,
    ServicingChange, ServicingDatedFee, ServicingDeposit, ServicingInterestAdjustment,
    ServicingLateFeeCalculation, ServicingLateFeeRule, ServicingLoanInput,
    ServicingPaymentOverride, ServicingRefund, SetAsideDueOn, SkipInterestRule,
    TermChangePaymentRule,
};

fn base_10k_12m(model: BillingModel) -> ServicingLoanInput {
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

fn monthly_paid(months: &[&str], amt: i64) -> Vec<ServicingDeposit> {
    months
        .iter()
        .map(|m| dep(&format!("P{m}"), &format!("2026-{m}-01"), amt))
        .collect()
}

fn cash_refund(id: &str, date: &str, amount_cents: i64) -> ServicingRefund {
    ServicingRefund {
        id: id.into(),
        effective_date: date.into(),
        amount_cents,
        mode: RefundMode::CashRefund,
        ..Default::default()
    }
}

#[test]
fn issue_277_amortized_post_maturity_fee_and_interest_charge_stay_on_last_bill() {
    let eleven = monthly_paid(
        &["02", "03", "04", "05", "06", "07", "08", "09", "10", "11", "12"],
        88_849,
    );

    // Late fee during term + regular $888.47 on Jan 1 leaves $15.00 past due on last bill.
    let mut fee_loan = base_10k_12m(BillingModel::Amortized);
    fee_loan.fees = vec![ServicingDatedFee {
        id: "FEE".into(),
        effective_date: "2026-05-10".into(),
        kind: DatedFeeKind::Late,
        amount_cents: 1_500,
        ..Default::default()
    }];
    fee_loan.deposits = eleven.clone();
    fee_loan.deposits.push(dep("PLAST", "2027-01-01", 88_847));

    for (day, exp_owed, exp_dpd) in [
        ("2027-01-01", 1_500, 0),
        ("2027-01-02", 1_501, 1),
        ("2027-01-15", 1_507, 14),
        ("2027-02-20", 1_525, 50),
        ("2027-06-01", 1_575, 151),
    ] {
        let mut inp = fee_loan.clone();
        inp.snapshot_date = day.into();
        let rep = evaluate_servicing_loan(&inp).unwrap();
        assert_eq!(rep.summary.payoff_quote_cents, exp_owed, "day={day}");
        assert!(rep.summary.total_past_due_cents >= 1_500 || day == "2027-01-01", "day={day}");
        assert_eq!(rep.highlights.days_past_due, exp_dpd, "day={day}");
        let last = rep.bills.last().unwrap();
        assert_eq!(
            last.scheduled_interest_cents + last.scheduled_principal_cents,
            last.total_due_cents,
            "day={day}"
        );
        assert_eq!(certify_servicing_loan(&inp).unwrap().status, "CERTIFIED", "day={day}");
    }

    // Nothing paid on Jan 1: bill must not shrink overnight on Jan 2.
    let mut unpaid = fee_loan.clone();
    unpaid.deposits = eleven.clone();
    unpaid.snapshot_date = "2027-01-02".into();
    let ur = evaluate_servicing_loan(&unpaid).unwrap();
    assert_eq!(ur.bills.last().unwrap().remaining_due_cents, 90_347);
    assert_eq!(ur.highlights.days_past_due, 1);
    assert_eq!(certify_servicing_loan(&unpaid).unwrap().status, "CERTIFIED");

    // Interest charge after maturity lands on the last bill.
    let mut ch_after = base_10k_12m(BillingModel::Amortized);
    ch_after.deposits = eleven;
    ch_after.deposits.push(dep("PLAST", "2027-01-01", 88_847));
    ch_after.interest_adjustments = vec![ServicingInterestAdjustment {
        id: "CHG".into(),
        effective_date: "2027-01-10".into(),
        amount_cents: 1_500,
        ..Default::default()
    }];
    ch_after.snapshot_date = "2027-01-15".into();
    let cr = evaluate_servicing_loan(&ch_after).unwrap();
    assert_eq!(cr.summary.payoff_quote_cents, 1_500);
    assert_eq!(cr.summary.total_past_due_cents, 1_500);
    assert_eq!(certify_servicing_loan(&ch_after).unwrap().status, "CERTIFIED");
}

#[test]
fn issue_278_and_281_reopened_early_payments_and_post_maturity_per_bill_order() {
    // #278: paid off Mar 20, $5,000 back Mar 25, every rebuilt bill paid 3 days early.
    let mut reopened = base_10k_12m(BillingModel::Amortized);
    let mut payoff_dep = dep("PAYOFF", "2026-03-20", 846_844);
    payoff_dep.refunds = vec![cash_refund("BACK", "2026-03-25", 500_000)];
    reopened.deposits = monthly_paid(&["02", "03"], 88_849);
    reopened.deposits.push(payoff_dep);
    reopened.snapshot_date = "2026-03-26".into();
    let plan: Vec<(String, i64)> = evaluate_servicing_loan(&reopened)
        .unwrap()
        .bills
        .into_iter()
        .filter(|b| b.remaining_due_cents > 0)
        .map(|b| (b.due_date, b.remaining_due_cents))
        .collect();
    assert_eq!(plan.len(), 7);
    let mut paid_early = reopened.clone();
    for (i, (due, amt)) in plan.iter().enumerate() {
        let d = twinpencils_core::date::Ymd::parse(due).unwrap().add_days(-3).to_iso();
        paid_early.deposits.push(dep(&format!("E{i}"), &d, *amt));
    }
    paid_early.snapshot_date = "2026-12-20".into();
    let er = evaluate_servicing_loan(&paid_early).unwrap();
    assert_eq!((er.summary.total_past_due_cents, er.highlights.days_past_due), (0, 0));
    assert_eq!(certify_servicing_loan(&paid_early).unwrap().status, "CERTIFIED");

    // Cross-issue (#278 + #281): reopened loan with last bill paid AFTER maturity (both flags true)
    // must not double-credit the final payment.
    let mut paid_late = reopened.clone();
    for (i, (due, amt)) in plan.iter().enumerate() {
        let d = twinpencils_core::date::Ymd::parse(due).unwrap().add_days(10).to_iso();
        paid_late.deposits.push(dep(&format!("L{i}"), &d, *amt));
    }
    paid_late.snapshot_date = "2027-01-11".into();
    let lr = evaluate_servicing_loan(&paid_late).unwrap();
    let mut dsi_late = paid_late.clone();
    dsi_late.billing_model = BillingModel::DailySimpleInterest;
    let dsi_lr = evaluate_servicing_loan(&dsi_late).unwrap();
    assert_eq!(lr.highlights.days_past_due, dsi_lr.highlights.days_past_due);
    assert_eq!(certify_servicing_loan(&paid_late).unwrap().status, "CERTIFIED");

    // #281: post-maturity payments preserve horizontal PER_BILL order matching DSI/MOB.
    let monthly = [
        ("2027-02-01", 337i64),
        ("2027-03-01", 334),
        ("2027-04-01", 335),
    ];
    for (k, &(snap, exp_dpd)) in monthly.iter().enumerate() {
        let mut inp = base_10k_12m(BillingModel::Amortized);
        inp.snapshot_date = snap.into();
        for &(d, _) in &monthly[..=k] {
            inp.deposits.push(dep(&format!("P{d}"), d, 88_849));
        }
        let r = evaluate_servicing_loan(&inp).unwrap();
        assert_eq!(r.highlights.days_past_due, exp_dpd, "snap={snap}");
        assert_eq!(r.bills.iter().filter(|b| b.remaining_due_cents == 0).count(), k + 1, "snap={snap}");
        assert_eq!(certify_servicing_loan(&inp).unwrap().status, "CERTIFIED", "snap={snap}");
    }
}

#[test]
fn issue_279_split_post_payoff_refunds_match_single_refund_all_models() {
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        let eval = |refunds: Vec<ServicingRefund>, snap: &str| {
            let mut inp = base_10k_12m(model);
            inp.deposits = monthly_paid(&["02", "03"], 88_849);
            let mut po = dep("PAYOFF", "2026-03-20", 846_844);
            po.refunds = refunds;
            inp.deposits.push(po);
            inp.snapshot_date = snap.into();
            let rep = evaluate_servicing_loan(&inp).unwrap();
            assert_eq!(certify_servicing_loan(&inp).unwrap().status, "CERTIFIED");
            (
                rep.summary.payoff_quote_cents,
                rep.summary.total_past_due_cents,
                rep.highlights.days_past_due,
            )
        };
        assert_eq!(
            eval(
                vec![cash_refund("R1", "2026-03-25", 60_000), cash_refund("R2", "2026-03-25", 40_000)],
                "2026-05-02"
            ),
            eval(vec![cash_refund("R1", "2026-03-25", 100_000)], "2026-05-02"),
            "{model:?}"
        );
        // Unpaid bill between two refunds stays late on all 3 models (incl. AMORTIZED).
        let (p_before, _, d_before) = eval(
            vec![cash_refund("R1", "2026-03-25", 800_000), cash_refund("R2", "2026-04-20", 46_844)],
            "2026-04-19",
        );
        let (p_after, _, d_after) = eval(
            vec![cash_refund("R1", "2026-03-25", 800_000), cash_refund("R2", "2026-04-20", 46_844)],
            "2026-04-20",
        );
        assert!(p_after >= p_before && d_before == 18 && d_after == 19, "{model:?}: {d_before}->{d_after}");
    }
}

#[test]
fn issue_280_re_age_set_aside_same_day_payment_and_contract_payment() {
    // 1. AMORTIZED same-day payment after RE_AGE leaves exact round balance and 0 leftover.
    for move_to_end in [true, false] {
        let mut inp = base_10k_12m(BillingModel::Amortized);
        inp.deposits = monthly_paid(&["02", "03", "04"], 88_849);
        inp.changes = vec![ServicingChange::ReAge {
            id: "R".into(),
            effective_date: "2026-10-15".into(),
            entered_date: None,
            move_missed_to_end: move_to_end,
            reason: String::new(),
        }];
        inp.snapshot_date = "2026-10-15".into();
        let before = evaluate_servicing_loan(&inp).unwrap().summary.payoff_quote_cents;
        inp.deposits.push(dep("PAY", "2026-10-15", before - 290_000));
        let after = evaluate_servicing_loan(&inp).unwrap();
        assert_eq!(after.summary.payoff_quote_cents, 290_000, "move={move_to_end}");
        assert_eq!(after.summary.unallocated_overpayment_cents, 0, "move={move_to_end}");
        assert_eq!(certify_servicing_loan(&inp).unwrap().status, "CERTIFIED", "move={move_to_end}");
    }

    // 2. Contract payment ending before term + RE_AGE(moveMissedToEnd: false): no lump-sum bill.
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        let mut inp = base_10k_12m(model);
        inp.principal_cents = 100_000;
        inp.contract_payment_cents = Some(15_000);
        inp.deposits = vec![dep("P02", "2026-02-01", 15_000)];
        inp.changes = vec![ServicingChange::ReAge {
            id: "R".into(),
            effective_date: "2026-04-15".into(),
            entered_date: None,
            move_missed_to_end: false,
            reason: String::new(),
        }];
        inp.snapshot_date = "2026-04-15".into();
        let r = evaluate_servicing_loan(&inp).unwrap();
        let open: Vec<_> = r.bills.iter().filter(|b| b.remaining_due_cents > 0).collect();
        for b in &open[..open.len() - 1] {
            assert_eq!(b.remaining_due_cents, 15_000, "{model:?}");
        }
        assert_eq!(certify_servicing_loan(&inp).unwrap().status, "CERTIFIED", "{model:?}");
    }

    // 3. MOB BY_DAYS + SET_ASIDE same-day payment closes month cleanly.
    let mut mob = base_10k_12m(BillingModel::MonthlyOnBalance);
    mob.partial_months = PartialMonthRule::ByDays;
    mob.deposits = monthly_paid(&["02", "03", "04", "05", "06", "07"], 88_849);
    mob.changes = vec![ServicingChange::SetAside {
        id: "SA".into(),
        effective_date: "2026-07-15".into(),
        entered_date: None,
        principal_cents: 150_000,
        interest_cents: 0,
        due_on: SetAsideDueOn::LastBill,
        reason: String::new(),
    }];
    mob.snapshot_date = "2026-07-15".into();
    let mob_owed = evaluate_servicing_loan(&mob).unwrap().summary.payoff_quote_cents;
    mob.deposits.push(dep("PAY", "2026-07-15", mob_owed - 90_000));
    assert_eq!(evaluate_servicing_loan(&mob).unwrap().summary.payoff_quote_cents, 90_000);
    assert_eq!(certify_servicing_loan(&mob).unwrap().status, "CERTIFIED");
}

#[test]
fn issue_282_zero_tolerance_final_bill_after_extra_principal_is_past_due() {
    for model in [BillingModel::DailySimpleInterest, BillingModel::MonthlyOnBalance] {
        let mut inp = ServicingLoanInput {
            id: "L282".into(),
            name: "L".into(),
            start_date: "2027-01-01".into(),
            snapshot_date: "2028-05-30".into(),
            principal_cents: 100_000,
            annual_rate_bps: 1200,
            annual_rate_pct: Some(12.0),
            term_months: 12,
            billing_model: model,
            convention: DayCountConvention::Actual365,
            rounding_mode: RoundingMode::RoundHalfUp,
            allocation_strategy: AllocationStrategy::Fifo,
            early_payment_window_days: Some(0),
            payment_overrides: (1..=12)
                .map(|p| ServicingPaymentOverride {
                    period: p,
                    payment_cents: 10_000,
                    reason: String::new(),
                    planned_at_origination: false,
                })
                .collect(),
            deposits: vec![
                dep("P1", "2027-02-01", 10_000),
                dep("P2", "2027-03-01", 10_000),
                dep("P3", "2027-04-01", 10_000),
                ServicingDeposit {
                    id: "X".into(),
                    effective_date: "2027-07-15".into(),
                    amount_cents: 5_000,
                    apply_to: vec!["PRINCIPAL".into()],
                    ..Default::default()
                },
            ],
            ..Default::default()
        };
        let r = evaluate_servicing_loan(&inp).unwrap();
        let last = r.bills.last().unwrap();
        assert_eq!((last.days_past_due, r.summary.total_past_due_cents), (150, r.summary.payoff_quote_cents), "{model:?}");
        assert_eq!(certify_servicing_loan(&inp).unwrap().status, "CERTIFIED", "{model:?}");

        // Early check: Mar 26 DSI has 10c left, 85 days past due.
        if model == BillingModel::DailySimpleInterest {
            inp.snapshot_date = "2028-03-26".into();
            let r2 = evaluate_servicing_loan(&inp).unwrap();
            assert_eq!(r2.bills.last().unwrap().days_past_due, 85);
            assert_eq!(certify_servicing_loan(&inp).unwrap().status, "CERTIFIED");
        }
    }
}

#[test]
fn issue_283_amortized_changes_after_late_payment_and_handoff_parity() {
    let eleven = monthly_paid(
        &["02", "03", "04", "05", "06", "07", "08", "09", "10", "11", "12"],
        88_849,
    );
    let check_close = |mut a: ServicingLoanInput, exp: i64, label: &str| {
        a.billing_model = BillingModel::Amortized;
        let got = evaluate_servicing_loan(&a).unwrap().summary.payoff_quote_cents;
        assert!((got - exp).abs() <= 2, "{label}: got={got}, exp={exp}");
        assert_eq!(certify_servicing_loan(&a).unwrap().status, "CERTIFIED", "{label}");
    };

    // SET_ASIDE after late payment
    let mut sa = base_10k_12m(BillingModel::Amortized);
    sa.deposits = eleven.clone();
    sa.deposits.push(dep("X", "2027-02-04", 5_000));
    sa.changes = vec![ServicingChange::SetAside {
        id: "SA".into(),
        effective_date: "2027-04-03".into(),
        entered_date: None,
        principal_cents: 10_000,
        interest_cents: 0,
        due_on: SetAsideDueOn::LastBill,
        reason: String::new(),
    }];
    sa.snapshot_date = "2027-06-10".into();
    check_close(sa, 88_153, "SET_ASIDE");

    // FORGIVE after late payment
    let mut fg = base_10k_12m(BillingModel::Amortized);
    fg.deposits = eleven.clone();
    fg.deposits.push(dep("X", "2027-01-24", 5_000));
    fg.changes = vec![ServicingChange::Forgive {
        id: "FG".into(),
        effective_date: "2027-03-28".into(),
        entered_date: None,
        principal_cents: 10_000,
        interest_cents: 0,
        fees_cents: 0,
        forgive_remaining: false,
        reason: String::new(),
    }];
    fg.snapshot_date = "2027-05-16".into();
    check_close(fg, 77_516, "FORGIVE");

    // ADD_TO_PRINCIPAL after late principal-only payment
    let mut cap = base_10k_12m(BillingModel::Amortized);
    cap.deposits = eleven.clone();
    cap.deposits.push(ServicingDeposit {
        id: "X".into(),
        effective_date: "2027-01-15".into(),
        amount_cents: 5_000,
        apply_to: vec!["PRINCIPAL".into()],
        ..Default::default()
    });
    cap.changes = vec![ServicingChange::AddToPrincipal {
        id: "C".into(),
        effective_date: "2027-02-20".into(),
        entered_date: None,
        interest_cents: Some(twinpencils_core::servicing::AddToPrincipalAmount::Cents(500)),
        fees_cents: None,
        reason: String::new(),
    }];
    cap.snapshot_date = "2027-04-26".into();
    check_close(cap, 87_061, "ADD_TO_PRINCIPAL");

    // balanceModifications before post-maturity refund
    let mut bm = base_10k_12m(BillingModel::Amortized);
    bm.deposits = eleven.clone();
    let mut p = dep("X", "2027-03-12", 20_000);
    p.refunds = vec![cash_refund("R", "2027-03-22", 5_000)];
    bm.deposits.push(p);
    bm.balance_modifications = vec![ServicingBalanceMod {
        id: "B".into(),
        effective_date: "2027-03-17".into(),
        amount_cents: 10_000,
        reason: String::new(),
        ..Default::default()
    }];
    bm.snapshot_date = "2027-06-01".into();
    check_close(bm, 88_158, "bal_mod_before_refund");

    // Interest credit conservation certificate passes after late payment.
    let mut cr = base_10k_12m(BillingModel::Amortized);
    cr.deposits = eleven;
    cr.deposits.push(dep("X", "2027-02-04", 5_000));
    cr.interest_adjustments = vec![ServicingInterestAdjustment {
        id: "CR".into(),
        effective_date: "2027-03-20".into(),
        amount_cents: -1_000,
        ..Default::default()
    }];
    cr.snapshot_date = "2027-06-10".into();
    check_close(cr, 87_376, "interest_credit_cert");

    // Post-late principal-only handoff parity.
    let h_base = ServicingLoanInput {
        id: "H".into(),
        name: "H".into(),
        start_date: "2027-01-11".into(),
        snapshot_date: "2028-03-06".into(),
        principal_cents: 100_000,
        annual_rate_bps: 1200,
        annual_rate_pct: Some(12.0),
        term_months: 4,
        billing_model: BillingModel::Amortized,
        convention: DayCountConvention::Actual365,
        rounding_mode: RoundingMode::RoundHalfUp,
        allocation_strategy: AllocationStrategy::Fifo,
        deposits: vec![ServicingDeposit {
            id: "X".into(),
            effective_date: "2028-02-05".into(),
            amount_cents: 25_619,
            apply_to: vec!["PRINCIPAL".into()],
            ..Default::default()
        }],
        ..Default::default()
    };
    let one = evaluate_servicing_loan(&h_base).unwrap();
    let mut cut = h_base.clone();
    cut.snapshot_date = "2028-02-05".into();
    let snap = evaluate_servicing_loan(&cut).unwrap().closing_snapshot;
    let mut next = h_base.clone();
    next.start_date = "2028-02-05".into();
    next.opening = Some(snap.clone());
    next.principal_cents = snap.principal_cents;
    next.term_months = snap.payments_left;
    next.deposits = Vec::new();
    let resumed = evaluate_servicing_loan(&next).unwrap();
    assert!((resumed.summary.payoff_quote_cents - one.summary.payoff_quote_cents).abs() <= 2);
}

#[test]
fn issue_284_mob_default_whole_rate_change_after_last_due_applies_by_days() {
    let eleven = monthly_paid(
        &["02", "03", "04", "05", "06", "07", "08", "09", "10", "11", "12"],
        88_849,
    );
    for (eff, rate, exp) in [
        ("2027-01-20", 6.0, 91_764i64),
        ("2027-02-01", 6.0, 91_926),
        ("2027-03-15", 6.0, 92_571),
        ("2027-02-01", 18.0, 96_324),
    ] {
        let mut inp = base_10k_12m(BillingModel::MonthlyOnBalance);
        inp.deposits = eleven.clone();
        inp.changes = vec![ServicingChange::Rate {
            id: "R".into(),
            effective_date: eff.into(),
            entered_date: None,
            annual_rate_bps: 0,
            annual_rate_pct: Some(rate),
            until: None,
            payment: RateChangePaymentRule::Keep,
            first_due_date: None,
            ignore_floor: false,
            ignore_cap: false,
        }];
        inp.snapshot_date = "2027-07-01".into();
        let got = evaluate_servicing_loan(&inp).unwrap().summary.payoff_quote_cents;
        assert!((got - exp).abs() <= 2, "eff={eff} rate={rate}: {got} vs {exp}");
        assert_eq!(certify_servicing_loan(&inp).unwrap().status, "CERTIFIED");
    }
}

#[test]
fn issue_285_re_age_after_last_due_date_and_mob_added_months() {
    let ten = monthly_paid(
        &["02", "03", "04", "05", "06", "07", "08", "09", "10", "11"],
        88_849,
    );
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        let mut inp = base_10k_12m(model);
        inp.deposits = ten.clone();
        inp.snapshot_date = "2027-04-01".into();
        let before = evaluate_servicing_loan(&inp).unwrap().summary.payoff_quote_cents;
        inp.changes = vec![ServicingChange::ReAge {
            id: "R".into(),
            effective_date: "2027-04-01".into(),
            entered_date: None,
            move_missed_to_end: true,
            reason: String::new(),
        }];
        let r = evaluate_servicing_loan(&inp).unwrap();
        assert_eq!(r.highlights.days_past_due, 0, "{model:?}");
        assert_eq!(r.summary.total_past_due_cents, 0, "{model:?}");
        assert!(r.summary.payoff_quote_cents >= before, "{model:?}");
        assert!(r.bills.iter().filter(|b| b.remaining_due_cents > 0).all(|b| b.due_date.as_str() > "2027-04-01"));
        assert_eq!(certify_servicing_loan(&inp).unwrap().status, "CERTIFIED", "{model:?}");

        // moveMissedToEnd: false after last due date emits RE_AGE_NO_BILL_LEFT and stays CERTIFIED.
        inp.changes = vec![ServicingChange::ReAge {
            id: "R".into(),
            effective_date: "2027-04-01".into(),
            entered_date: None,
            move_missed_to_end: false,
            reason: String::new(),
        }];
        let r2 = evaluate_servicing_loan(&inp).unwrap();
        assert!(r2.warnings.iter().any(|w| w.code == "RE_AGE_NO_BILL_LEFT"), "{model:?}");
        assert_eq!(certify_servicing_loan(&inp).unwrap().status, "CERTIFIED", "{model:?}");
    }

    // MOB: extra payment inside RE_AGE added month never drops overnight.
    let mut mob = base_10k_12m(BillingModel::MonthlyOnBalance);
    mob.deposits = monthly_paid(&["02", "03", "04"], 88_849);
    mob.deposits.push(dep("EXTRA", "2027-03-15", 200_000));
    mob.changes = vec![ServicingChange::ReAge {
        id: "R".into(),
        effective_date: "2026-10-15".into(),
        entered_date: None,
        move_missed_to_end: true,
        reason: String::new(),
    }];
    let mut prev = 0i64;
    for day in ["2027-03-15", "2027-03-20", "2027-03-31", "2027-04-01", "2027-04-03"] {
        mob.snapshot_date = day.into();
        let r = evaluate_servicing_loan(&mob).unwrap();
        assert!(r.summary.payoff_quote_cents >= prev, "{day}: {} < {prev}", r.summary.payoff_quote_cents);
        assert_eq!(certify_servicing_loan(&mob).unwrap().status, "CERTIFIED", "{day}");
        prev = r.summary.payoff_quote_cents;
    }
}

#[test]
fn issue_286_last_bill_late_fee_stable_and_early_ending_payoff_retains_fee() {
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        let mut inp = ServicingLoanInput {
            id: "P".into(),
            name: "P".into(),
            start_date: "2026-01-01".into(),
            principal_cents: 100_000,
            annual_rate_bps: 1200,
            annual_rate_pct: Some(12.0),
            term_months: 4,
            billing_model: model,
            convention: DayCountConvention::Thirty360,
            rounding_mode: RoundingMode::RoundHalfUp,
            allocation_strategy: AllocationStrategy::Fifo,
            early_payment_window_days: Some(0),
            late_fee_rule: Some(ServicingLateFeeRule {
                grace_days: 10,
                extend_grace_to_business_day: false,
                holiday_calendar: None,
                custom_holidays: Vec::new(),
                calculation: ServicingLateFeeCalculation {
                    mode: LateFeeCalcMode::PercentOfInstallment,
                    rate_pct: Some(5.0),
                    ..Default::default()
                },
                max_occurrences_per_period: 1,
                anti_pyramiding: true,
                apply_to_loan: true,
                assess_on_skipped: false,
                assess_while_suspended: false,
            }),
            deposits: monthly_paid(&["02", "03", "04"], 25_628),
            ..Default::default()
        };
        for day in ["2026-05-12", "2026-08-01", "2027-05-12", "2029-05-12"] {
            inp.snapshot_date = day.into();
            let fee = evaluate_servicing_loan(&inp)
                .unwrap()
                .late_fees
                .into_iter()
                .find(|f| f.due_date == "2026-05-01")
                .unwrap()
                .expected_fee_cents;
            assert!((fee - 1_281).abs() <= 1, "{model:?} {day}: {fee}");
        }
    }

    // Early-ending BI_WEEKLY payoff retains its 12th late fee with $0 overpayment.
    let mut bw = ServicingLoanInput {
        id: "W".into(),
        name: "W".into(),
        start_date: "2026-01-12".into(),
        snapshot_date: "2026-07-05".into(),
        principal_cents: 100_000,
        annual_rate_bps: 1200,
        annual_rate_pct: Some(12.0),
        term_months: 12,
        payment_frequency: PaymentFrequency::BiWeekly,
        contract_payment_cents: Some(10_254),
        billing_model: BillingModel::DailySimpleInterest,
        convention: DayCountConvention::Actual365,
        rounding_mode: RoundingMode::RoundHalfUp,
        allocation_strategy: AllocationStrategy::Fifo,
        late_fee_rule: Some(ServicingLateFeeRule {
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
        }),
        ..Default::default()
    };
    let owed = evaluate_servicing_loan(&bw).unwrap().summary.payoff_quote_cents;
    bw.deposits = vec![dep("PAYOFF", "2026-07-05", owed)];
    let paid = evaluate_servicing_loan(&bw).unwrap();
    assert_eq!((paid.summary.payoff_quote_cents, paid.summary.unallocated_overpayment_cents), (0, 0));
}

#[test]
fn issue_287_temporary_rate_and_modify_rate_order_independent() {
    let lower = ServicingChange::Rate {
        id: "LOWER".into(),
        effective_date: "2026-03-10".into(),
        entered_date: None,
        annual_rate_bps: 0,
        annual_rate_pct: Some(3.0),
        until: Some("2026-07-10".into()),
        payment: RateChangePaymentRule::Keep,
        first_due_date: None,
        ignore_floor: false,
        ignore_cap: false,
    };
    let modified = ServicingChange::Modify {
        id: "MOD".into(),
        effective_date: "2026-04-15".into(),
        entered_date: None,
        first_due_date: "2026-05-01".into(),
        payments: Some(12),
        annual_rate_bps: None,
        annual_rate_pct: Some(9.0),
        payment_cents: None,
        unpaid_interest: ModifyUnpaidInterestRule::Keep,
        past_due_bills: ModifyPastDueBillsRule::Keep,
        set_aside_cents: None,
        ignore_floor: false,
        ignore_cap: false,
        reason: String::new(),
    };
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        let mut a = base_10k_12m(model);
        a.changes = vec![lower.clone(), modified.clone()];
        a.snapshot_date = "2026-06-20".into();
        let mut b = a.clone();
        b.changes = vec![modified.clone(), lower.clone()];
        let ra = evaluate_servicing_loan(&a).unwrap();
        let rb = evaluate_servicing_loan(&b).unwrap();
        assert_eq!(ra.summary.payoff_quote_cents, rb.summary.payoff_quote_cents, "{model:?}");
        if model == BillingModel::DailySimpleInterest {
            assert_eq!(ra.summary.payoff_quote_cents, 1_042_167);
        }
        assert_eq!(certify_servicing_loan(&a).unwrap().status, "CERTIFIED", "{model:?}");
        assert_eq!(certify_servicing_loan(&b).unwrap().status, "CERTIFIED", "{model:?}");
    }
}

#[test]
fn issue_288_arm_schedule_preserves_eighth_percent_rates() {
    let base_arm = ArmScheduleInput {
        start_date: "2027-01-01".into(),
        principal_cents: 30_000_000,
        term_months: 360,
        initial_annual_rate_bps: 0,
        initial_annual_rate_pct: Some(5.125),
        fixed_periods: 60,
        adjustment_interval_periods: 12,
        margin_bps: 225,
        index_rates_bps: vec![ArmIndexObservation {
            effective_period: 61,
            index_bps: 288,
        }],
        initial_cap_bps: 500,
        periodic_cap_bps: 200,
        lifetime_cap_bps: 500,
        lifetime_floor_bps: 0,
        rate_rounding_increment_pct: Some(0.125),
        payment_cap_bps: None,
        neg_amort_cap_pct: None,
        rounding_mode: RoundingMode::RoundHalfUp,
    };
    let rep = evaluate_arm_schedule(&base_arm).unwrap();
    assert_eq!(rep.periods[0].interest_cents, 128_125);
    assert_eq!(rep.periods[0].annual_rate_pct, 5.125);
    assert_eq!(rep.periods[60].annual_rate_pct, 5.125);
    assert_eq!(
        certify_mortgage_servicing(&MortgageCertificationInput {
            escrow: None,
            pmi: None,
            arm: Some(base_arm),
            buydown: None,
        })
        .unwrap()
        .status,
        "CERTIFIED"
    );
}

#[test]
fn issue_289_post_payoff_advance_reopens_bills_before_payments_and_changes() {
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        let mut base = base_10k_12m(model);
        if model == BillingModel::MonthlyOnBalance {
            base.partial_months = PartialMonthRule::ByDays;
        }
        base.deposits = vec![dep("FEB", "2026-02-01", 88_849)];
        base.snapshot_date = "2026-03-20".into();
        let owed = evaluate_servicing_loan(&base).unwrap().summary.payoff_quote_cents;
        base.deposits.push(dep("PAYOFF", "2026-03-20", owed));
        base.balance_modifications = vec![ServicingBalanceMod {
            id: "NEW".into(),
            effective_date: "2026-05-10".into(),
            amount_cents: 300_000,
            reason: "NEW_ADVANCE".into(),
            ..Default::default()
        }];

        // Paying the 3 new bills on time leaves the loan current on every model (incl. MOB).
        let mut paid = base.clone();
        paid.deposits.extend([
            dep("X0", "2026-06-01", 88_849),
            dep("X1", "2026-07-01", 88_849),
            dep("X2", "2026-08-01", 88_849),
        ]);
        for day in ["2026-06-02", "2026-06-15", "2026-07-15", "2026-08-15"] {
            paid.snapshot_date = day.into();
            let r = evaluate_servicing_loan(&paid).unwrap();
            assert_eq!((r.summary.total_past_due_cents, r.highlights.days_past_due), (0, 0), "{model:?} {day}");
        }

        if model != BillingModel::Amortized {
            // SKIP agreed after the advance removes June 1 bill.
            let mut sk = base.clone();
            sk.changes = vec![ServicingChange::Skip {
                id: "S".into(),
                effective_date: "2026-05-11".into(),
                entered_date: None,
                due_date: "2026-06-01".into(),
                interest: SkipInterestRule::NextPayments,
                extend_term: true,
            }];
            sk.snapshot_date = "2026-05-20".into();
            let sr = evaluate_servicing_loan(&sk).unwrap();
            assert!(
                sr.bills.iter().filter(|b| b.remaining_due_cents > 0).all(|b| b.due_date.as_str() >= "2026-07-01"),
                "{model:?}"
            );
            assert_eq!(certify_servicing_loan(&sk).unwrap().status, "CERTIFIED", "{model:?}");

            // TERM +3 RECALCULATE rebuilds 11 bills.
            let mut tm = base;
            tm.changes = vec![ServicingChange::Term {
                id: "T".into(),
                effective_date: "2026-05-11".into(),
                entered_date: None,
                add_payments: 3,
                payment: TermChangePaymentRule::Recalculate,
                first_due_date: None,
            }];
            tm.snapshot_date = "2026-05-20".into();
            let tr = evaluate_servicing_loan(&tm).unwrap();
            assert_eq!(tr.bills.iter().filter(|b| b.remaining_due_cents > 0).count(), 11, "{model:?}");
        }
    }
}

#[test]
fn issue_291_reopened_closing_snapshot_handoff_parity() {
    let base_terms = |model: BillingModel| {
        let mut inp = base_10k_12m(model);
        inp.contract_payment_cents = Some(88_849);
        if model == BillingModel::MonthlyOnBalance {
            inp.partial_months = PartialMonthRule::ByDays;
        }
        inp
    };
    let hand_over = |loan: &ServicingLoanInput, day: &str| {
        let mut cut = loan.clone();
        cut.snapshot_date = day.into();
        let snap = evaluate_servicing_loan(&cut).unwrap().closing_snapshot;
        let mut next = base_terms(loan.billing_model);
        next.start_date = day.into();
        next.opening = Some(snap.clone());
        next.principal_cents = snap.principal_cents;
        next.term_months = snap.payments_left;
        next.payment_frequency = snap.payment_frequency.unwrap_or(PaymentFrequency::Monthly);
        next.contract_payment_cents = snap.regular_payment_cents;
        next.deposits = Vec::new();
        (snap, next)
    };
    let advanced = |model: BillingModel, adv_day: &str| {
        let mut loan = base_terms(model);
        loan.deposits = vec![dep("FEB", "2026-02-01", 88_849)];
        loan.snapshot_date = "2026-03-20".into();
        let owed = evaluate_servicing_loan(&loan).unwrap().summary.payoff_quote_cents;
        loan.deposits.push(dep("PAYOFF", "2026-03-20", owed));
        loan.balance_modifications = vec![ServicingBalanceMod {
            id: "NEW".into(),
            effective_date: adv_day.into(),
            amount_cents: 300_000,
            reason: "NEW_ADVANCE".into(),
            ..Default::default()
        }];
        loan
    };
    let refunded = |model: BillingModel, ref_day: &str, mode: RefundMode| {
        let mut loan = base_terms(model);
        loan.deposits = vec![dep("FEB", "2026-02-01", 88_849)];
        loan.snapshot_date = "2026-03-20".into();
        let owed = evaluate_servicing_loan(&loan).unwrap().summary.payoff_quote_cents;
        let mut po = dep("PAYOFF", "2026-03-20", owed);
        po.refunds = vec![ServicingRefund {
            id: "R".into(),
            effective_date: ref_day.into(),
            amount_cents: 500_000,
            mode,
            ..Default::default()
        }];
        loan.deposits.push(po);
        loan
    };

    // Case 1: $3,000 advance in payoff month (Mar 25), handed over Mar 25.
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        let loan = advanced(model, "2026-03-25");
        let (snap, next) = hand_over(&loan, "2026-03-25");
        assert_eq!(snap.paid_ahead_cents, 0, "{model:?} paid_ahead");
        let mut check_31 = next.clone();
        check_31.snapshot_date = "2026-03-31".into();
        let r31 = evaluate_servicing_loan(&check_31).unwrap();
        assert_eq!(r31.summary.payoff_quote_cents, 300_500, "{model:?} mar31");
        assert_eq!(certify_servicing_loan(&check_31).unwrap().status, "CERTIFIED", "{model:?}");
        let mut check_apr10 = next.clone();
        check_apr10.snapshot_date = "2026-04-10".into();
        let r10 = evaluate_servicing_loan(&check_apr10).unwrap();
        assert_eq!((r10.summary.total_past_due_cents, r10.highlights.days_past_due), (88_849, 9), "{model:?}");

        // Paying all 4 bills on their due dates closes cleanly at $0.00.
        let mut pays = Vec::new();
        for i in 0..4 {
            let due = format!("2026-0{}-01", 4 + i);
            let mut probe = next.clone();
            probe.deposits = pays.clone();
            probe.snapshot_date = due.clone();
            let first = evaluate_servicing_loan(&probe)
                .unwrap()
                .bills
                .into_iter()
                .find(|b| b.remaining_due_cents > 0)
                .unwrap();
            assert_eq!(first.due_date, due, "{model:?}");
            pays.push(dep(&format!("P{i}"), &due, first.remaining_due_cents));
        }
        let mut end = next;
        end.deposits = pays;
        end.snapshot_date = "2026-07-15".into();
        assert_eq!(evaluate_servicing_loan(&end).unwrap().summary.payoff_quote_cents, 0, "{model:?}");
    }

    // Case 2: $3,000 advance in later month (May 10), handed over May 10 (incl. AMORTIZED #269 interaction).
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        let loan = advanced(model, "2026-05-10");
        let (snap, mut next) = hand_over(&loan, "2026-05-10");
        if model == BillingModel::Amortized {
            assert_eq!(snap.current_period_scheduled_interest_cents, Some(2_100));
        }
        next.snapshot_date = "2026-06-01".into();
        assert_eq!(evaluate_servicing_loan(&next).unwrap().summary.payoff_quote_cents, 302_100, "{model:?}");
        assert_eq!(certify_servicing_loan(&next).unwrap().status, "CERTIFIED", "{model:?}");
    }

    // Case 3: $5,000 CASH_REFUND on Mar 25 & May 10 preserves kept money across handoff on DSI/MOB.
    for model in [BillingModel::DailySimpleInterest, BillingModel::MonthlyOnBalance] {
        for day in ["2026-03-25", "2026-05-10"] {
            let mut loan = refunded(model, day, RefundMode::CashRefund);
            loan.snapshot_date = "2026-06-15".into();
            let one = evaluate_servicing_loan(&loan).unwrap();
            let (_, mut next) = hand_over(&loan, day);
            next.snapshot_date = "2026-06-15".into();
            let two = evaluate_servicing_loan(&next).unwrap();
            assert_eq!((two.summary.total_past_due_cents, two.highlights.days_past_due), (0, 0), "{model:?} {day}");
            let one_b = one.bills.iter().find(|b| b.remaining_due_cents > 0).unwrap();
            let two_b = two.bills.iter().find(|b| b.remaining_due_cents > 0).unwrap();
            assert_eq!((two_b.due_date.as_str(), two_b.remaining_due_cents), (one_b.due_date.as_str(), one_b.remaining_due_cents), "{model:?} {day}");
        }
        // Control: #279 split refunds handed over on second refund day preserve kept money.
        let mut split = base_terms(model);
        split.deposits = vec![dep("FEB", "2026-02-01", 88_849)];
        split.snapshot_date = "2026-03-20".into();
        let owed = evaluate_servicing_loan(&split).unwrap().summary.payoff_quote_cents;
        let mut po = dep("PAYOFF", "2026-03-20", owed);
        po.refunds = vec![cash_refund("R1", "2026-03-25", 300_000), cash_refund("R2", "2026-03-25", 200_000)];
        split.deposits.push(po);
        split.snapshot_date = "2026-06-15".into();
        let single_r = evaluate_servicing_loan(&{
            let mut s = refunded(model, "2026-03-25", RefundMode::CashRefund);
            s.snapshot_date = "2026-06-15".into();
            s
        }).unwrap();
        let (_, mut split_next) = hand_over(&split, "2026-03-25");
        split_next.snapshot_date = "2026-06-15".into();
        let split_r = evaluate_servicing_loan(&split_next).unwrap();
        assert_eq!(split_r.summary.payoff_quote_cents, single_r.summary.payoff_quote_cents, "{model:?} #279+#291");
        assert_eq!(split_r.highlights.days_past_due, 0, "{model:?} #279+#291");
    }

    // Controls: REVERSAL of payoff matches never-paid-off snapshot.
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        let mut rev = refunded(model, "2026-03-25", RefundMode::BackdatedReversal);
        rev.deposits[1].refunds[0].amount_cents = rev.deposits[1].amount_cents;
        rev.snapshot_date = "2026-03-25".into();
        let mut never = base_terms(model);
        never.deposits = vec![dep("FEB", "2026-02-01", 88_849)];
        never.snapshot_date = "2026-03-25".into();
        assert_eq!(
            serde_json::to_value(evaluate_servicing_loan(&rev).unwrap().closing_snapshot).unwrap(),
            serde_json::to_value(evaluate_servicing_loan(&never).unwrap().closing_snapshot).unwrap(),
            "{model:?} reversal"
        );
    }
}
