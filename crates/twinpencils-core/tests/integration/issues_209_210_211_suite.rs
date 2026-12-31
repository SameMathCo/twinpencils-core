//! Consolidated regression suite for v0.16.0 (#209, #210, #211).

use twinpencils_core::calendar::{days_between_convention, DayCountConvention};
use twinpencils_core::date::Ymd;
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{
    evaluate_servicing_loan, AllocationStrategy, BillingModel, DepositExcessPolicy,
    PartialMonthMode, PartialMonthRule, PaymentFrequency, RefundMode, ServicingBalanceMod,
    ServicingChange, ServicingDeposit, ServicingDueDateOverride, ServicingLoanInput,
    ServicingPaymentOverride, ServicingRateOverride, ServicingRefund, TermChangePaymentRule,
    WaterfallScope,
};
use twinpencils_core::tila::{generate_tila_disclosure_dated, TilaPaymentRow};

fn base_loan(billing_model: BillingModel) -> ServicingLoanInput {
    ServicingLoanInput {
        id: "L".into(),
        name: "L".into(),
        start_date: "2026-01-01".into(),
        snapshot_date: "2026-04-01".into(),
        principal_cents: 1_000_000,
        annual_rate_pct: Some(12.0),
        term_months: 12,
        contract_payment_cents: Some(88_849),
        billing_model,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfUp,
        allocation_strategy: AllocationStrategy::Fifo,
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

fn assert_certified(loan: &ServicingLoanInput) {
    let cert = certify_servicing_loan(loan).expect("certify");
    assert_eq!(cert.invariants.len(), 7);
    assert_eq!(
        cert.status, "CERTIFIED",
        "expected CERTIFIED for {}, got {:?}",
        loan.id, cert.invariants
    );
}

#[test]
fn issue_209_single_payment_appendix_j_and_validation() {
    let cases = [
        // (start, due, principal, fee, expected_apr_2dp)
        ("2026-01-01", "2026-07-01", 100_000, 5_000, "10.53"), // 6m whole -> ppy = 2
        ("2026-01-01", "2026-04-01", 100_000, 5_000, "21.05"), // 3m whole -> ppy = 4
        ("2026-01-01", "2026-03-17", 100_000, 5_000, "25.61"), // 75d odd (<12m) -> ppy = 365/75
        ("2026-01-01", "2027-01-01", 100_000, 10_000, "11.11"), // 12m exact -> ppy = 1
        ("2026-01-01", "2027-07-01", 100_000, 10_000, "7.23"),  // 18m whole (>12m)
        ("2026-01-01", "2027-03-17", 100_000, 10_000, "9.08"),  // 1y + 75d odd (>12m)
        ("2026-01-31", "2026-02-28", 100_000, 5_000, "63.16"),  // Jan 31 -> Feb 28 whole 1m
        ("2026-02-28", "2026-03-31", 100_000, 5_000, "63.16"),  // Feb 28 -> Mar 31 whole 1m
        ("2024-01-01", "2024-07-01", 100_000, 5_000, "10.53"),  // leap year 6m whole
        ("2024-01-01", "2024-03-16", 100_000, 5_000, "25.61"),  // leap year 75d odd
        ("2024-01-01", "2025-01-01", 100_000, 10_000, "11.11"), // leap year 12m exact
        ("2024-01-01", "2025-03-17", 100_000, 10_000, "9.05"),  // leap year 1y + 76d odd
    ];
    for (start_s, due_s, prin, fee, expected) in cases {
        let start = Ymd::parse(start_s).unwrap();
        let row = TilaPaymentRow {
            payment_number: 1,
            payment_date: due_s.into(),
            payment_amount_cents: prin,
            principal_cents: prin,
            interest_cents: 0,
            fees_cents: 0,
            balance_cents: 0,
        };
        let disc = generate_tila_disclosure_dated(start, prin, fee, vec![row], 12.0)
            .unwrap_or_else(|e| panic!("failed {start_s}->{due_s}: {e}"));
        assert_eq!(
            format!("{:.2}", disc.annual_percentage_rate_pct),
            expected,
            "mismatch for {start_s}->{due_s}"
        );
    }

    // Fail-closed periods_per_year validation
    let valid_row = vec![TilaPaymentRow {
        payment_number: 1,
        payment_date: "2026-07-01".into(),
        payment_amount_cents: 100_000,
        principal_cents: 100_000,
        interest_cents: 0,
        fees_cents: 0,
        balance_cents: 0,
    }];
    let s = Ymd::parse("2026-01-01").unwrap();
    for bad in [f64::NAN, f64::INFINITY, 0.0, -12.0, 367.0, 500.0] {
        assert!(
            generate_tila_disclosure_dated(s, 100_000, 5_000, valid_row.clone(), bad).is_err(),
            "expected error for periods_per_year={bad}"
        );
    }

    // Non-circular ProofCertificateV1 check + ±0.05% APR tamper killer
    let loan = ServicingLoanInput {
        start_date: "2026-01-01".into(),
        first_due_date: Some("2026-07-01".into()),
        snapshot_date: "2026-01-01".into(),
        principal_cents: 100_000,
        origination_fee_cents: 5_000,
        annual_rate_pct: Some(0.0),
        term_months: 1,
        contract_payment_cents: Some(100_000),
        billing_model: BillingModel::MonthlyOnBalance,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfUp,
        allocation_strategy: AllocationStrategy::Fifo,
        ..Default::default()
    };
    let mut report = evaluate_servicing_loan(&loan).unwrap();
    let cert = certify_servicing_loan(&loan).unwrap();
    assert_eq!(cert.invariants.len(), 7);
    assert_eq!(cert.status, "CERTIFIED");

    // Tamper APR by +0.05% -> verifier must reject
    report.tila.annual_percentage_rate_pct += 0.05;
    let bad = verify_servicing_report_invariants(&loan, &report).unwrap();
    assert_eq!(bad.invariants.len(), 7);
    assert_eq!(bad.status, "INVARIANT_FAILED", "tampered +0.05% APR must fail");

    // Tamper APR by -0.05% -> verifier must reject
    report.tila.annual_percentage_rate_pct -= 0.10;
    let bad2 = verify_servicing_report_invariants(&loan, &report).unwrap();
    assert_eq!(bad2.status, "INVARIANT_FAILED", "tampered -0.05% APR must fail");
}

#[test]
fn issue_210_thirty_360_us_month_ends_and_may_31_mod_freq() {
    // Standalone pure two-date 30U/360 stays unchanged (Jan 15 -> Jan 31 = 16 days)
    let jan15 = Ymd::parse("2026-01-15").unwrap();
    let jan31 = Ymd::parse("2026-01-31").unwrap();
    assert_eq!(
        days_between_convention(jan15, jan31, DayCountConvention::Thirty360Us),
        16
    );

    // IO year on 30U/360 with month-end due dates (Jan 31 / Apr 30 / Feb 28 / Feb 29) = exact $1,200.00
    for (start_d, end_d) in [
        ("2026-01-31", "2027-01-31"),
        ("2026-04-30", "2027-04-30"),
        ("2024-02-29", "2025-02-28"),
        ("2025-02-28", "2026-02-28"),
    ] {
        for model in [
            BillingModel::Amortized,
            BillingModel::DailySimpleInterest,
            BillingModel::MonthlyOnBalance,
        ] {
            let loan = ServicingLoanInput {
                id: format!("EOM-{start_d}-{model:?}"),
                start_date: start_d.into(),
                snapshot_date: end_d.into(),
                principal_cents: 1_000_000,
                annual_rate_pct: Some(12.0),
                term_months: 13,
                interest_only_periods: 12,
                contract_payment_cents: None,
                billing_model: model,
                convention: DayCountConvention::Thirty360Us,
                rounding_mode: RoundingMode::RoundHalfUp,
                allocation_strategy: AllocationStrategy::Fifo,
                ..Default::default()
            };
            let rep = evaluate_servicing_loan(&loan).unwrap();
            assert_eq!(
                rep.summary.payoff_quote_cents, 1_120_000,
                "360-day year failed for {start_d} {model:?}: got {}",
                rep.summary.payoff_quote_cents
            );
            assert_certified(&loan);
        }
    }

    // Adversarial: MODIFY and FREQUENCY signed on May 31 switching to SEMI_MONTHLY [15, 31]
    // with firstDueDate Jun 15, and MONTHLY dueDay 31 with firstDueDate Jun 30.
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        let mod_sm = ServicingLoanInput {
            id: format!("M31-SM-{model:?}"),
            start_date: "2026-01-31".into(),
            snapshot_date: "2026-07-15".into(),
            principal_cents: 1_000_000,
            annual_rate_pct: Some(12.0),
            term_months: 13,
            interest_only_periods: 12,
            contract_payment_cents: None,
            billing_model: model,
            convention: DayCountConvention::Thirty360Us,
            rounding_mode: RoundingMode::RoundHalfUp,
            allocation_strategy: AllocationStrategy::Fifo,
            changes: vec![ServicingChange::Frequency {
                id: "F1".into(),
                effective_date: "2026-05-31".into(),
                entered_date: None,
                payment_frequency: PaymentFrequency::SemiMonthly,
                first_due_date: "2026-06-15".into(),
                due_days: Some([15, 31]),
                due_day: None,
                payments: Some(12),
                payment: TermChangePaymentRule::Recalculate,
                payment_cents: None,
                reason: String::new(),
            }],
            ..Default::default()
        };
        let rep = evaluate_servicing_loan(&mod_sm).unwrap();
        // Jan 31 -> May 31 is 4 full months (120d = $400), May 31 -> Jun 15 is 15d ($50), -> Jun 30 is 15d ($50), -> Jul 15 is 15d ($50) = 165d = $550.00!
        // On AMORTIZED, the new 12-payment semi-monthly schedule amortizes principal on Jun 15 & Jun 30 ($12.18 less interest -> 1_053_782).
        let expected_sm = if model == BillingModel::Amortized {
            1_053_782
        } else {
            1_055_000
        };
        assert_eq!(
            rep.summary.payoff_quote_cents, expected_sm,
            "May 31 FREQUENCY->SM [15,31] double-counted May 31 for {model:?}: got {}",
            rep.summary.payoff_quote_cents
        );
        assert_certified(&mod_sm);

        let mod_m31 = ServicingLoanInput {
            id: format!("M31-M-{model:?}"),
            start_date: "2026-01-15".into(),
            snapshot_date: "2026-06-30".into(),
            principal_cents: 1_000_000,
            annual_rate_pct: Some(12.0),
            term_months: 13,
            interest_only_periods: 12,
            contract_payment_cents: None,
            billing_model: model,
            convention: DayCountConvention::Thirty360Us,
            rounding_mode: RoundingMode::RoundHalfUp,
            allocation_strategy: AllocationStrategy::Fifo,
            changes: vec![ServicingChange::Frequency {
                id: "F2".into(),
                effective_date: "2026-05-31".into(),
                entered_date: None,
                payment_frequency: PaymentFrequency::Monthly,
                first_due_date: "2026-06-30".into(),
                due_days: None,
                due_day: Some(31),
                payments: Some(8),
                payment: TermChangePaymentRule::Recalculate,
                payment_cents: None,
                reason: String::new(),
            }],
            ..Default::default()
        };
        let rep2 = evaluate_servicing_loan(&mod_m31).unwrap();
        // Jan 15 -> May 31 = 135d, May 31 -> Jun 30 = 30d => total 165d = $550.00
        assert_eq!(
            rep2.summary.payoff_quote_cents, 1_055_000,
            "May 31 FREQUENCY->MONTHLY dd=31 drifted for {model:?}: got {}",
            rep2.summary.payoff_quote_cents
        );
        assert_certified(&mod_m31);
    }

    // DUE_DATE move to Feb-EOM under THIRTY_360_US
    let feb_move = ServicingLoanInput {
        id: "FEB-MOVE".into(),
        start_date: "2026-01-15".into(),
        snapshot_date: "2026-04-30".into(),
        principal_cents: 1_000_000,
        annual_rate_pct: Some(12.0),
        term_months: 13,
        interest_only_periods: 12,
        contract_payment_cents: None,
        billing_model: BillingModel::DailySimpleInterest,
        convention: DayCountConvention::Thirty360Us,
        rounding_mode: RoundingMode::RoundHalfUp,
        allocation_strategy: AllocationStrategy::Fifo,
        changes: vec![ServicingChange::DueDate {
            id: "DD".into(),
            effective_date: "2026-02-10".into(),
            entered_date: None,
            due_date: "2026-02-15".into(),
            new_due_date: "2026-02-28".into(),
            due_day: Some(31),
        }],
        ..Default::default()
    };
    let rep_feb = evaluate_servicing_loan(&feb_move).unwrap();
    // Jan 15 -> Feb 28 (anchor 31 -> 30): 45d; Feb 28 -> Apr 30: 60d => 105d = $350.00
    assert_eq!(rep_feb.summary.payoff_quote_cents, 1_035_000);
    assert_certified(&feb_move);
}

#[test]
fn issue_211_1_waterfall_scope_defaults_and_fail_closed() {
    for model in [BillingModel::DailySimpleInterest, BillingModel::MonthlyOnBalance] {
        let mut l = base_loan(model);
        l.waterfall_scope = Some(WaterfallScope::PerBill);
        assert!(
            evaluate_servicing_loan(&l).is_err(),
            "{model:?} must reject explicit PER_BILL"
        );

        l.waterfall_scope = None;
        let rep_default = evaluate_servicing_loan(&l).unwrap();
        l.waterfall_scope = Some(WaterfallScope::AllDueBills);
        let rep_explicit = evaluate_servicing_loan(&l).unwrap();
        assert_eq!(
            rep_default.summary.payoff_quote_cents,
            rep_explicit.summary.payoff_quote_cents
        );
        assert_certified(&l);
    }

    let mut amort = base_loan(BillingModel::Amortized);
    amort.waterfall_scope = Some(WaterfallScope::PerBill);
    assert!(evaluate_servicing_loan(&amort).is_ok());
    amort.waterfall_scope = Some(WaterfallScope::AllDueBills);
    assert!(evaluate_servicing_loan(&amort).is_ok());
    assert_certified(&amort);
}

#[test]
fn issue_211_2_mob_multi_bill_early_payment_window() {
    let mut loan = base_loan(BillingModel::MonthlyOnBalance);
    loan.payment_frequency = PaymentFrequency::Weekly;
    loan.term_months = 26;
    loan.contract_payment_cents = Some(39_671);
    loan.early_payment_window_days = Some(14);
    loan.snapshot_date = "2026-01-02".into();

    // Two payments vs one combined payment -> bit-exact $45.29 interest
    let mut two = loan.clone();
    two.deposits = vec![
        dep("P1", "2026-01-02", 39_671),
        dep("P2", "2026-01-02", 39_671),
    ];
    let mut one = loan.clone();
    one.deposits = vec![dep("P1", "2026-01-02", 79_342)];
    let rep_two = evaluate_servicing_loan(&two).unwrap();
    let rep_one = evaluate_servicing_loan(&one).unwrap();
    assert_eq!(rep_two.summary.total_paid_interest_cents, 4_529);
    assert_eq!(rep_one.summary.total_paid_interest_cents, 4_529);
    assert_eq!(
        rep_one.summary.payoff_quote_cents,
        rep_two.summary.payoff_quote_cents
    );
    assert_certified(&one);
    assert_certified(&two);

    // 3-bill window
    let mut three_sep = loan.clone();
    three_sep.early_payment_window_days = Some(21);
    three_sep.deposits = vec![
        dep("P1", "2026-01-02", 39_671),
        dep("P2", "2026-01-02", 39_671),
        dep("P3", "2026-01-02", 39_671),
    ];
    let mut three_one = three_sep.clone();
    three_one.deposits = vec![dep("P1", "2026-01-02", 119_013)];
    let r3a = evaluate_servicing_loan(&three_sep).unwrap();
    let r3b = evaluate_servicing_loan(&three_one).unwrap();
    assert_eq!(
        r3a.summary.total_paid_interest_cents,
        r3b.summary.total_paid_interest_cents
    );
    assert_certified(&three_one);

    // excessTo: PRINCIPAL stops after current bill
    let mut exc_prin = loan.clone();
    exc_prin.deposits = vec![ServicingDeposit {
        excess_to: Some(DepositExcessPolicy::Principal),
        ..dep("P1", "2026-01-02", 79_342)
    }];
    let re = evaluate_servicing_loan(&exc_prin).unwrap();
    assert_eq!(re.summary.total_paid_interest_cents, 2_308);
    assert_certified(&exc_prin);

    // Pre-due cash refund unwinds all early-assessed bills LIFO
    let mut refund_loan = loan.clone();
    refund_loan.snapshot_date = "2026-01-05".into();
    refund_loan.deposits = vec![ServicingDeposit {
        refunds: vec![ServicingRefund {
            id: "R1".into(),
            effective_date: "2026-01-04".into(),
            entered_date: None,
            amount_cents: 79_342,
            mode: RefundMode::CashRefund,
            reason: String::new(),
        }],
        ..dep("P1", "2026-01-02", 79_342)
    }];
    let rr = evaluate_servicing_loan(&refund_loan).unwrap();
    // Both early-assessed weekly bills ($45.29) were unwound LIFO; only 4 days of partial-month accrual remain on 2026-01-05.
    assert_eq!(rr.bills[0].total_paid_cents, 0);
    assert_eq!(rr.bills[1].total_paid_cents, 0);
    assert_eq!(rr.summary.total_paid_interest_cents, 0);
    assert_eq!(rr.summary.payoff_quote_cents, 1_001_258);
    assert_certified(&refund_loan);

    // Catch-up + 2 early bills
    let mut catchup = loan.clone();
    catchup.snapshot_date = "2026-01-09".into();
    catchup.deposits = vec![dep("P1", "2026-01-09", 119_013)];
    let mut catchup_sep = catchup.clone();
    catchup_sep.deposits = vec![
        dep("P1", "2026-01-09", 39_671),
        dep("P2", "2026-01-09", 39_671),
        dep("P3", "2026-01-09", 39_671),
    ];
    let rc1 = evaluate_servicing_loan(&catchup).unwrap();
    let rc2 = evaluate_servicing_loan(&catchup_sep).unwrap();
    assert_eq!(
        rc1.summary.total_paid_interest_cents,
        rc2.summary.total_paid_interest_cents
    );
    assert_certified(&catchup);
}

#[test]
fn issue_211_3_mob_split_whole_period_day_share() {
    let all_convs = [
        DayCountConvention::Thirty360,
        DayCountConvention::Thirty360Us,
        DayCountConvention::ActualActualIcma,
        DayCountConvention::Actual365,
        DayCountConvention::ActualActual,
        DayCountConvention::Actual360,
        DayCountConvention::ThirtyActual,
    ];
    for conv in all_convs {
        let mut loan = base_loan(BillingModel::MonthlyOnBalance);
        loan.convention = conv;
        for (deps, extra_day, due) in [
            (vec![dep("P1", "2026-02-01", 88_849)], "2026-02-10", "2026-03-01"),
            (
                vec![
                    dep("P1", "2026-02-01", 88_849),
                    dep("P2", "2026-03-01", 88_849),
                ],
                "2026-03-10",
                "2026-04-01",
            ),
        ] {
            loan.snapshot_date = due.into();
            loan.deposits = deps.clone();
            let without = evaluate_servicing_loan(&loan).unwrap();
            let mut with_extra = deps;
            with_extra.push(ServicingDeposit {
                extra_principal_rule: Some(PartialMonthMode::ByDays),
                ..dep("E", extra_day, 100)
            });
            loan.deposits = with_extra;
            let with = evaluate_servicing_loan(&loan).unwrap();
            let saved = without.summary.payoff_quote_cents - with.summary.payoff_quote_cents;
            assert!(
                (100..=103).contains(&saved),
                "{conv:?} {extra_day}: expected 100..=103 saved, got {saved}"
            );
            assert_certified(&loan);
        }
    }

    // Mid-month rate change on ACTUAL_365 (+0.01% for 22/31 days of Mar)
    let mut rc = base_loan(BillingModel::MonthlyOnBalance);
    rc.convention = DayCountConvention::Actual365;
    rc.partial_months = PartialMonthRule::ByDays;
    rc.deposits = vec![
        dep("P1", "2026-02-01", 88_849),
        dep("P2", "2026-03-01", 88_849),
    ];
    rc.rate_overrides = vec![ServicingRateOverride {
        effective_date: "2026-03-10".into(),
        annual_rate_pct: Some(12.01),
        ..Default::default()
    }];
    let rep_rc = evaluate_servicing_loan(&rc).unwrap();
    let more = rep_rc.summary.payoff_quote_cents - 849_929;
    assert!((4..=6).contains(&more), "expected +4..=6¢, got {more}");
    assert_certified(&rc);

    // Non-whole short first period under BY_DAYS continues using convention directly
    let mut short_p = base_loan(BillingModel::MonthlyOnBalance);
    short_p.convention = DayCountConvention::Actual365;
    short_p.start_date = "2026-01-15".into();
    short_p.first_due_date = Some("2026-02-01".into());
    short_p.snapshot_date = "2026-02-01".into();
    short_p.partial_months = PartialMonthRule::ByDays;
    let rep_short = evaluate_servicing_loan(&short_p).unwrap();
    // 17/365 of $10,000 * 12% = $55.89
    assert_eq!(rep_short.bills[0].scheduled_interest_cents, 5_589);
    assert_certified(&short_p);
}

#[test]
fn issue_211_4_planned_at_origination_payment_and_rate_overrides() {
    // Reg Z Appendix J (c)(2)(i), (c)(4)(i), and Official Comment 22(a)(1)-4
    let mut pmts_c2 = vec![25_000i64];
    pmts_c2.extend(std::iter::repeat_n(23_000i64, 23));
    let mut pmts_c4 = vec![25_000i64];
    pmts_c4.extend(std::iter::repeat_n(23_000i64, 22));
    pmts_c4.push(28_000i64);
    let mut pmts_22a = Vec::new();
    pmts_22a.extend(std::iter::repeat_n(21_071i64, 24));
    pmts_22a.extend(std::iter::repeat_n(22_025i64, 24));
    pmts_22a.extend(std::iter::repeat_n(22_259i64, 12));

    for (name, expected_apr, advanced_cents, regular_cents, pmts) in [
        ("c2i", "10.08", 500_000i64, 23_000i64, pmts_c2),
        ("c4i", "10.90", 500_000i64, 23_000i64, pmts_c4),
        ("22a1-4", "10.75", 1_000_000i64, 21_071i64, pmts_22a),
    ] {
        let total: i64 = pmts.iter().sum();
        let ovs: Vec<ServicingPaymentOverride> = pmts
            .iter()
            .enumerate()
            .filter(|&(i, &amt)| amt != regular_cents && i + 1 < pmts.len())
            .map(|(i, &amt)| ServicingPaymentOverride {
                period: (i + 1) as u32,
                payment_cents: amt,
                planned_at_origination: true,
                ..Default::default()
            })
            .collect();
        let loan = ServicingLoanInput {
            id: name.into(),
            start_date: "2026-01-10".into(),
            first_due_date: Some("2026-02-10".into()),
            snapshot_date: "2026-01-10".into(),
            principal_cents: total,
            origination_fee_cents: total - advanced_cents,
            annual_rate_pct: Some(0.0),
            term_months: pmts.len() as u32,
            contract_payment_cents: Some(regular_cents),
            billing_model: BillingModel::MonthlyOnBalance,
            convention: DayCountConvention::Thirty360,
            rounding_mode: RoundingMode::RoundHalfUp,
            allocation_strategy: AllocationStrategy::Fifo,
            payment_overrides: ovs,
            ..Default::default()
        };
        let rep = evaluate_servicing_loan(&loan).unwrap();
        let got: Vec<i64> = rep
            .tila
            .payment_schedule
            .iter()
            .map(|r| r.payment_amount_cents)
            .collect();
        assert_eq!(got, pmts, "{name} payment schedule mismatch");
        assert_eq!(
            format!("{:.2}", rep.tila.annual_percentage_rate_pct),
            expected_apr,
            "{name} APR mismatch"
        );
        assert_certified(&loan);
    }

    // planned_at_origination: false does NOT affect TILA
    let mut unplanned = base_loan(BillingModel::MonthlyOnBalance);
    unplanned.snapshot_date = "2026-01-01".into();
    let baseline = evaluate_servicing_loan(&unplanned).unwrap();
    unplanned.payment_overrides = vec![ServicingPaymentOverride {
        period: 1,
        payment_cents: 120_000,
        planned_at_origination: false,
        ..Default::default()
    }];
    unplanned.rate_overrides = vec![ServicingRateOverride {
        effective_date: "2026-06-01".into(),
        annual_rate_pct: Some(18.0),
        planned_at_origination: false,
        ..Default::default()
    }];
    let with_unplanned = evaluate_servicing_loan(&unplanned).unwrap();
    assert_eq!(
        baseline.tila.annual_percentage_rate_pct,
        with_unplanned.tila.annual_percentage_rate_pct
    );

    // planned_at_origination: true on rate_overrides + combined planned advance + MOB extra_principal: ByDays
    let mut step = base_loan(BillingModel::MonthlyOnBalance);
    step.convention = DayCountConvention::Actual365;
    step.contract_payment_cents = None;
    step.snapshot_date = "2026-01-01".into();
    step.partial_months = PartialMonthRule::Separate {
        period_length: PartialMonthMode::Whole,
        extra_principal: PartialMonthMode::ByDays,
    };
    step.rate_overrides = vec![ServicingRateOverride {
        effective_date: "2026-04-15".into(),
        annual_rate_pct: Some(18.0),
        planned_at_origination: true,
        ..Default::default()
    }];
    step.balance_modifications = vec![ServicingBalanceMod {
        id: "BM1".into(),
        effective_date: "2026-03-15".into(),
        entered_date: None,
        amount_cents: 100_000,
        reason: String::new(),
        planned_at_origination: true,
    }];
    let rep_step = evaluate_servicing_loan(&step).unwrap();
    assert!(
        rep_step.tila.annual_percentage_rate_pct > 13.0,
        "expected step-rate TILA APR > 13%, got {}",
        rep_step.tila.annual_percentage_rate_pct
    );
    assert_certified(&step);
}

#[test]
fn sweep_20261226_amortized_icma_modify_on_prev_due_certifies() {
    let loan = ServicingLoanInput {
        id: "ICMA-MOD-PREV-DUE".into(),
        start_date: "2025-12-17".into(),
        snapshot_date: "2026-03-17".into(),
        principal_cents: 1_830_000,
        annual_rate_pct: Some(11.17),
        term_months: 9,
        contract_payment_cents: Some(212_914),
        billing_model: BillingModel::Amortized,
        convention: DayCountConvention::ActualActualIcma,
        rounding_mode: RoundingMode::RoundHalfUp,
        allocation_strategy: AllocationStrategy::Fifo,
        deposits: vec![
            dep("P1", "2026-01-17", 212_914),
            dep("P2", "2026-02-17", 212_914),
            dep("P3", "2026-03-17", 212_914),
        ],
        changes: vec![ServicingChange::Modify {
            id: "c".into(),
            effective_date: "2026-03-17".into(),
            entered_date: None,
            first_due_date: "2026-04-27".into(),
            payments: Some(10),
            payment_cents: None,
            annual_rate_bps: None,
            annual_rate_pct: None,
            unpaid_interest: twinpencils_core::servicing::ModifyUnpaidInterestRule::Keep,
            past_due_bills: twinpencils_core::servicing::ModifyPastDueBillsRule::Clear,
            set_aside_cents: None,
            ignore_floor: false,
            ignore_cap: false,
            reason: String::new(),
        }],
        ..Default::default()
    };
    let rep = evaluate_servicing_loan(&loan).unwrap();
    assert_eq!(rep.bills[3].scheduled_interest_cents, 15_625);
    assert_certified(&loan);
}

#[test]
fn issue_213_twice_a_month_apr_across_models_month_ends_and_edges() {
    let mk = |bm: BillingModel, start: &str, first: &str, bps: i64, due_days: [u8; 2], terms: u32| {
        ServicingLoanInput {
            id: "SEMI".into(),
            name: "SEMI".into(),
            start_date: start.into(),
            first_due_date: Some(first.into()),
            snapshot_date: start.into(),
            principal_cents: 500_000,
            annual_rate_bps: bps,
            term_months: terms,
            payment_frequency: PaymentFrequency::SemiMonthly,
            due_days: Some(due_days),
            billing_model: bm,
            convention: DayCountConvention::Thirty360,
            rounding_mode: RoundingMode::RoundHalfUp,
            allocation_strategy: AllocationStrategy::Fifo,
            ..Default::default()
        }
    };

    // All 4 month-end lengths (28, 29, 30, 31) x 12% & 30% x all 3 billing models
    // (MonthlyOnBalance with partialMonths: BY_DAYS so odd first period 2027-02-02..02-16 accrues 14/15, not a whole 1/24)
    for bm in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        for bps in [1200, 3000] {
            let want = bps as f64 / 100.0;
            for (start, first) in [
                ("2027-02-02", "2027-02-16"),
                ("2028-02-02", "2028-02-16"),
                ("2027-04-02", "2027-04-16"),
                ("2027-03-05", "2027-03-16"),
            ] {
                let mut loan = mk(bm, start, first, bps, [1, 16], 12);
                if bm == BillingModel::MonthlyOnBalance {
                    loan.partial_months = PartialMonthRule::ByDays;
                }
                let rep = evaluate_servicing_loan(&loan).unwrap();
                let rounded = (rep.tila.annual_percentage_rate_pct * 100.0).round() / 100.0;
                assert!(
                    (rounded - want).abs() < 1e-9,
                    "{bm:?} {bps}bps {start}: expected {want:.2}%, got {:.4}%",
                    rep.tila.annual_percentage_rate_pct
                );
                assert_certified(&loan);
            }
        }
    }

    // $250 origination fee from 2027-03-05 at 30% -> 50.73%
    let mut fee_loan = mk(
        BillingModel::DailySimpleInterest,
        "2027-03-05",
        "2027-03-16",
        3000,
        [1, 16],
        12,
    );
    fee_loan.origination_fee_cents = 25_000;
    let rep_fee = evaluate_servicing_loan(&fee_loan).unwrap();
    assert_eq!(
        format!("{:.2}", rep_fee.tila.annual_percentage_rate_pct),
        "50.73"
    );
    assert_certified(&fee_loan);

    // Long first period on dueDays: [15, 31] starting on Feb 28 (k=0 must share even-parity measuring_day = 31)
    let long_first = mk(
        BillingModel::DailySimpleInterest,
        "2026-12-10",
        "2027-02-28",
        3000,
        [15, 31],
        12,
    );
    let rep_lf = evaluate_servicing_loan(&long_first).unwrap();
    // Solve Appendix J (c)(1) directly with measuring_day=31:
    // step_back_months(2027-02-28, 2, 31) = 2026-12-31; 2026-12-10..2026-12-31 = 21 days -> (2*30 + 21)/15 = 5 + 6/15.
    let t0 = 5u32;
    let f0 = 6.0 / 15.0;
    let worth = |r: f64| -> f64 {
        rep_lf
            .tila
            .payment_schedule
            .iter()
            .enumerate()
            .map(|(k, p)| (p.payment_amount_cents as f64) / ((1.0 + f0 * r) * (1.0 + r).powi((t0 + k as u32) as i32)))
            .sum()
    };
    let (mut lo, mut hi) = (0.0f64, 1.0f64);
    for _ in 0..100 {
        let mid = 0.5 * (lo + hi);
        if worth(mid) > 500_000.0 {
            lo = mid;
        } else {
            hi = mid;
        }
    }
    let want_lf = 2400.0 * 0.5 * (lo + hi);
    assert!(
        (rep_lf.tila.annual_percentage_rate_pct - want_lf).abs() < 0.001,
        "long first [15,31] Feb 28: want {want_lf:.4}%, got {:.4}%",
        rep_lf.tila.annual_percentage_rate_pct
    );
    assert_certified(&long_first);

    // 2-payment semi-monthly loans (no stack overflow, CERTIFIED)
    for (start, first, pair) in [
        ("2027-02-02", "2027-02-15", [15, 28]),
        ("2027-02-15", "2027-02-28", [16, 28]),
    ] {
        let two = mk(BillingModel::DailySimpleInterest, start, first, 2400, pair, 2);
        let rep = evaluate_servicing_loan(&two).unwrap();
        assert_eq!(rep.tila.payment_schedule.len(), 2);
        assert_certified(&two);
    }

    // dueDays: [12, 28] across February (16d/14d alternating half-months on THIRTY_360; must match Appendix J (c)(1) with t0=0, f0=10/15)
    let feb_12_28 = mk(
        BillingModel::DailySimpleInterest,
        "2027-02-02",
        "2027-02-12",
        3000,
        [12, 28],
        12,
    );
    let rep_12_28 = evaluate_servicing_loan(&feb_12_28).unwrap();
    let f0_12_28 = 10.0 / 15.0;
    let worth_12_28 = |r: f64| -> f64 {
        rep_12_28
            .tila
            .payment_schedule
            .iter()
            .enumerate()
            .map(|(k, p)| (p.payment_amount_cents as f64) / ((1.0 + f0_12_28 * r) * (1.0 + r).powi(k as i32)))
            .sum()
    };
    let (mut lo_12, mut hi_12) = (0.0f64, 1.0f64);
    for _ in 0..100 {
        let mid = 0.5 * (lo_12 + hi_12);
        if worth_12_28(mid) > 500_000.0 {
            lo_12 = mid;
        } else {
            hi_12 = mid;
        }
    }
    let want_12_28 = 2400.0 * 0.5 * (lo_12 + hi_12);
    assert!(
        (rep_12_28.tila.annual_percentage_rate_pct - want_12_28).abs() < 0.001,
        "dueDays [12,28]: want {want_12_28:.4}%, got {:.4}%",
        rep_12_28.tila.annual_percentage_rate_pct
    );
    assert_certified(&feb_12_28);

    // Moved due date overrides (period 4: 28 -> 31 on [15, 28] and 31 -> 30 on [15, 31]) stay CERTIFIED
    for (pair, moved) in [([15, 28], "2027-03-31"), ([15, 31], "2027-03-30")] {
        let mut mv = mk(
            BillingModel::DailySimpleInterest,
            "2027-02-02",
            "2027-02-15",
            3000,
            pair,
            12,
        );
        mv.due_date_overrides = vec![ServicingDueDateOverride {
            period: 4,
            due_date: moved.into(),
            reason: String::new(),
        }];
        assert!(evaluate_servicing_loan(&mv).is_ok());
        assert_certified(&mv);
    }

    // Direct generate_tila_disclosure_dated negative cases: series[0] < start and duplicate dates
    let mk_row = |n: u32, dt: &str, amt: i64| TilaPaymentRow {
        payment_number: n,
        payment_date: dt.into(),
        payment_amount_cents: amt,
        principal_cents: 0,
        interest_cents: 0,
        fees_cents: 0,
        balance_cents: 0,
    };
    let r_pre = generate_tila_disclosure_dated(
        Ymd::parse("2027-03-01").unwrap(),
        100_000,
        0,
        vec![mk_row(1, "2027-02-16", 52_000), mk_row(2, "2027-03-16", 52_000)],
        24.0,
    )
    .unwrap();
    assert!(r_pre.annual_percentage_rate_pct.is_finite() && r_pre.annual_percentage_rate_pct >= 0.0);

    let r_dup = generate_tila_disclosure_dated(
        Ymd::parse("2027-02-02").unwrap(),
        100_000,
        0,
        vec![
            mk_row(1, "2027-02-16", 35_000),
            mk_row(2, "2027-02-16", 35_000),
            mk_row(3, "2027-03-01", 35_000),
        ],
        24.0,
    )
    .unwrap();
    assert!(r_dup.annual_percentage_rate_pct.is_finite() && r_dup.annual_percentage_rate_pct >= 0.0);
}

#[test]
fn issue_213_verifier_rejects_old_buggy_semi_monthly_apr() {
    let loan = ServicingLoanInput {
        id: "SEMI-TAMPER".into(),
        name: "SEMI-TAMPER".into(),
        start_date: "2027-02-02".into(),
        first_due_date: Some("2027-02-16".into()),
        snapshot_date: "2027-02-02".into(),
        principal_cents: 500_000,
        annual_rate_bps: 3000,
        term_months: 12,
        payment_frequency: PaymentFrequency::SemiMonthly,
        due_days: Some([1, 16]),
        billing_model: BillingModel::DailySimpleInterest,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfUp,
        allocation_strategy: AllocationStrategy::Fifo,
        ..Default::default()
    };
    let mut report = evaluate_servicing_loan(&loan).unwrap();
    assert_eq!(format!("{:.2}", report.tila.annual_percentage_rate_pct), "30.00");
    let ok_cert = verify_servicing_report_invariants(&loan, &report).unwrap();
    assert_eq!(ok_cert.status, "CERTIFIED");

    // Exact 0.15.1 buggy value (30.32%) must be rejected by INV_SCHEDULE_CONSERVATION (verify_tila_appendix_j)
    report.tila.annual_percentage_rate_pct = 30.32;
    let bad_cert = verify_servicing_report_invariants(&loan, &report).unwrap();
    assert_eq!(bad_cert.invariants.len(), 7);
    assert_eq!(bad_cert.status, "INVARIANT_FAILED");
    assert!(
        !bad_cert
            .invariants
            .iter()
            .find(|i| i.id == "INV_SCHEDULE_CONSERVATION")
            .unwrap()
            .passed,
        "INV_SCHEDULE_CONSERVATION must reject old 30.32% semi-monthly APR"
    );
}

#[test]
fn issue_215_actual_actual_icma_moved_to_feb_end_and_tamper_killer() {
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::Amortized,
        BillingModel::MonthlyOnBalance,
    ] {
        // 2027 common year, due on 7th, moved to Feb 27 / Feb 28 / Mar 1
        let row_2027: Vec<i64> = ["2027-02-27", "2027-02-28", "2027-03-01"]
            .iter()
            .map(|&new_due| {
                let mut l = base_loan(model);
                l.id = format!("I215-{model:?}-2027-{new_due}");
                l.start_date = "2026-12-07".into();
                l.first_due_date = Some("2027-01-07".into());
                l.snapshot_date = "2027-01-07".into();
                l.term_months = 24;
                l.interest_only_periods = 23;
                l.contract_payment_cents = None;
                l.convention = DayCountConvention::ActualActualIcma;
                l.partial_months = if model == BillingModel::MonthlyOnBalance { PartialMonthRule::ByDays } else { PartialMonthRule::Whole };
                l.changes = vec![ServicingChange::DueDate {
                    id: "c".into(),
                    effective_date: "2027-01-07".into(),
                    entered_date: None,
                    due_date: "2027-02-07".into(),
                    new_due_date: new_due.into(),
                    due_day: None,
                }];
                assert_certified(&l);
                evaluate_servicing_loan(&l)
                    .unwrap()
                    .bills
                    .iter()
                    .find(|b| b.due_date == new_due)
                    .unwrap()
                    .scheduled_interest_cents
            })
            .collect();
        assert_eq!(row_2027, vec![17_143, 17_500, 17_857], "model={model:?}");

        // 2028 leap year, due on 7th, moved to Feb 28 / Feb 29 / Mar 1
        let row_2028: Vec<i64> = ["2028-02-28", "2028-02-29", "2028-03-01"]
            .iter()
            .map(|&new_due| {
                let mut l = base_loan(model);
                l.id = format!("I215-{model:?}-2028-{new_due}");
                l.start_date = "2027-12-07".into();
                l.first_due_date = Some("2028-01-07".into());
                l.snapshot_date = "2028-01-07".into();
                l.term_months = 24;
                l.interest_only_periods = 23;
                l.contract_payment_cents = None;
                l.convention = DayCountConvention::ActualActualIcma;
                l.partial_months = if model == BillingModel::MonthlyOnBalance { PartialMonthRule::ByDays } else { PartialMonthRule::Whole };
                l.changes = vec![ServicingChange::DueDate {
                    id: "c".into(),
                    effective_date: "2028-01-07".into(),
                    entered_date: None,
                    due_date: "2028-02-07".into(),
                    new_due_date: new_due.into(),
                    due_day: None,
                }];
                assert_certified(&l);
                evaluate_servicing_loan(&l)
                    .unwrap()
                    .bills
                    .iter()
                    .find(|b| b.due_date == new_due)
                    .unwrap()
                    .scheduled_interest_cents
            })
            .collect();
        assert_eq!(row_2028, vec![17_241, 17_586, 17_931], "model={model:?}");

        // Due on 15th and 20th moved to Feb 28, 2027
        let others: Vec<i64> = [(15, "15"), (20, "20")]
            .iter()
            .map(|(_, dd)| {
                let mut l = base_loan(model);
                l.start_date = format!("2026-12-{dd}");
                l.first_due_date = Some(format!("2027-01-{dd}"));
                l.snapshot_date = format!("2027-01-{dd}");
                l.term_months = 24;
                l.interest_only_periods = 23;
                l.contract_payment_cents = None;
                l.convention = DayCountConvention::ActualActualIcma;
                l.partial_months = if model == BillingModel::MonthlyOnBalance { PartialMonthRule::ByDays } else { PartialMonthRule::Whole };
                l.changes = vec![ServicingChange::DueDate {
                    id: "c".into(),
                    effective_date: format!("2027-01-{dd}"),
                    entered_date: None,
                    due_date: format!("2027-02-{dd}"),
                    new_due_date: "2027-02-28".into(),
                    due_day: None,
                }];
                evaluate_servicing_loan(&l)
                    .unwrap()
                    .bills
                    .iter()
                    .find(|b| b.due_date == "2027-02-28")
                    .unwrap()
                    .scheduled_interest_cents
            })
            .collect();
        assert_eq!(others, vec![14_643, 12_857], "model={model:?}");

        // Keep #210 behavior for 30/360 and 30U/360
        for conv in [DayCountConvention::Thirty360, DayCountConvention::Thirty360Us] {
            for (due_day_opt, snap, exp_first) in [(None, "2027-04-28", 17_000), (Some(31), "2027-04-30", 17_667)] {
                let mut l = base_loan(model);
                l.start_date = "2026-12-07".into();
                l.first_due_date = Some("2027-01-07".into());
                l.snapshot_date = snap.into();
                l.term_months = 24;
                l.interest_only_periods = 23;
                l.contract_payment_cents = None;
                l.convention = conv;
                l.partial_months = if model == BillingModel::MonthlyOnBalance { PartialMonthRule::ByDays } else { PartialMonthRule::Whole };
                l.changes = vec![ServicingChange::DueDate {
                    id: "c".into(),
                    effective_date: "2027-01-07".into(),
                    entered_date: None,
                    due_date: "2027-02-07".into(),
                    new_due_date: "2027-02-28".into(),
                    due_day: due_day_opt,
                }];
                let rep = evaluate_servicing_loan(&l).unwrap();
                let slice: Vec<i64> = rep.bills[1..4].iter().map(|b| b.scheduled_interest_cents).collect();
                assert_eq!(slice, vec![exp_first, 10_000, 10_000], "{model:?} {conv:?} {due_day_opt:?}");
                assert_certified(&l);
            }
        }
    }

    // Tamper killer: old buggy $167.74 on ACTUAL_ACTUAL_ICMA Feb 28 MUST fail ProofCertificateV1
    let mut l = base_loan(BillingModel::DailySimpleInterest);
    l.start_date = "2026-12-07".into();
    l.first_due_date = Some("2027-01-07".into());
    l.snapshot_date = "2027-06-28".into();
    l.term_months = 24;
    l.interest_only_periods = 23;
    l.contract_payment_cents = None;
    l.convention = DayCountConvention::ActualActualIcma;
    l.changes = vec![ServicingChange::DueDate {
        id: "c".into(),
        effective_date: "2027-01-07".into(),
        entered_date: None,
        due_date: "2027-02-07".into(),
        new_due_date: "2027-02-28".into(),
        due_day: None,
    }];
    let mut report = evaluate_servicing_loan(&l).unwrap();
    assert_eq!(report.summary.accrued_interest_to_snapshot_cents, 67_500);
    assert_eq!(verify_servicing_report_invariants(&l, &report).unwrap().status, "CERTIFIED");
    report.bills[1].scheduled_interest_cents = 16_774;
    report.bills[1].total_due_cents = 16_774;
    report.bills[1].remaining_due_cents = 16_774;
    report.summary.accrued_interest_to_snapshot_cents = 66_774;
    report.summary.payoff_quote_cents -= 726;
    let bad = verify_servicing_report_invariants(&l, &report).unwrap();
    assert_eq!(bad.invariants.len(), 7);
    assert_eq!(bad.status, "INVARIANT_FAILED", "tampered $167.74 Feb 28 ICMA bill must fail");
}

#[test]
fn issue_216_mob_incomplete_month_day_count_handoff_and_suspension() {
    let base_mob = |conv: DayCountConvention, snap: &str| {
        let mut l = base_loan(BillingModel::MonthlyOnBalance);
        l.start_date = "2026-01-10".into();
        l.first_due_date = Some("2026-02-10".into());
        l.snapshot_date = snap.into();
        l.contract_payment_cents = None;
        l.convention = conv;
        l
    };
    let days = [
        "2026-01-20",
        "2026-02-10",
        "2026-02-20",
        "2026-03-09",
        "2026-03-10",
        "2026-04-09",
    ];
    let accrued = |conv: DayCountConvention| -> Vec<i64> {
        days.iter()
            .map(|&d| {
                let l = base_mob(conv, d);
                assert_certified(&l);
                evaluate_servicing_loan(&l).unwrap().summary.accrued_interest_to_snapshot_cents
            })
            .collect()
    };
    assert_eq!(accrued(DayCountConvention::Actual360), vec![3_333, 10_000, 13_333, 19_000, 20_000, 30_000]);
    assert_eq!(accrued(DayCountConvention::Actual365), vec![3_288, 10_000, 13_288, 18_877, 20_000, 29_863]);
    assert_eq!(accrued(DayCountConvention::ActualActual), vec![3_288, 10_000, 13_288, 18_877, 20_000, 29_863]);
    assert_eq!(accrued(DayCountConvention::ActualActualIcma), vec![3_226, 10_000, 13_571, 19_643, 20_000, 29_677]);
    assert_eq!(accrued(DayCountConvention::Thirty360), vec![3_333, 10_000, 13_333, 19_667, 20_000, 29_667]);

    // Tamper killer: old ICMA value ($32.26) on ACTUAL_360 Jan 20 MUST fail ProofCertificateV1
    let l360 = base_mob(DayCountConvention::Actual360, "2026-01-20");
    let mut r360 = evaluate_servicing_loan(&l360).unwrap();
    r360.summary.accrued_interest_to_snapshot_cents = 3_226;
    r360.summary.payoff_quote_cents = 1_003_226;
    let bad = verify_servicing_report_invariants(&l360, &r360).unwrap();
    assert_eq!(bad.invariants.len(), 7);
    assert_eq!(bad.status, "INVARIANT_FAILED", "tampered $32.26 on ACTUAL_360 MOB payoff must fail");

    // #211 #3 still holds: $1.00 extra inside a month saves $1.01 on the next due date
    for conv in [
        DayCountConvention::Actual360,
        DayCountConvention::Actual365,
        DayCountConvention::ActualActual,
        DayCountConvention::ActualActualIcma,
        DayCountConvention::ThirtyActual,
        DayCountConvention::Thirty360,
        DayCountConvention::Thirty360Us,
    ] {
        let mut l0 = base_mob(conv, "2026-03-10");
        l0.partial_months = PartialMonthRule::ByDays;
        let mut l1 = l0.clone();
        l1.deposits = vec![ServicingDeposit {
            id: "x".into(),
            effective_date: "2026-02-20".into(),
            amount_cents: 100,
            apply_to: vec!["PRINCIPAL".into()],
            ..Default::default()
        }];
        let p0 = evaluate_servicing_loan(&l0).unwrap().summary.payoff_quote_cents;
        let p1 = evaluate_servicing_loan(&l1).unwrap().summary.payoff_quote_cents;
        assert_eq!(p0 - p1, 101, "conv={conv:?}");
        assert_certified(&l1);
    }

    // Helper for exact 0c mid-month hand-off parity (single and double hand-off)
    let handoff = |whole: &ServicingLoanInput, over: &str| -> ServicingLoanInput {
        let mut w = whole.clone();
        w.snapshot_date = over.into();
        let over_y = Ymd::parse(over).unwrap();
        fn ch_eff(c: &ServicingChange) -> &str {
            match c {
                ServicingChange::Rate { effective_date, .. }
                | ServicingChange::AccrualSuspend { effective_date, .. }
                | ServicingChange::AccrualResume { effective_date, .. } => effective_date.as_str(),
                _ => unreachable!("unexpected change in test"),
            }
        }
        w.deposits.retain(|d| Ymd::parse(&d.effective_date).unwrap() <= over_y);
        w.changes.retain(|c| Ymd::parse(ch_eff(c)).unwrap() <= over_y);
        let rep = evaluate_servicing_loan(&w).unwrap();
        let op = rep.closing_snapshot;
        let mut s = whole.clone();
        s.start_date = over.into();
        s.principal_cents = op.principal_cents;
        s.term_months = op.payments_left;
        s.contract_payment_cents = op.regular_payment_cents;
        s.payment_frequency = op.payment_frequency.unwrap_or(whole.payment_frequency);
        s.interest_only_periods = 0;
        s.deposits.retain(|d| Ymd::parse(&d.effective_date).unwrap() > over_y);
        s.changes.retain(|c| Ymd::parse(ch_eff(c)).unwrap() > over_y);
        s.opening = Some(op);
        s
    };

    let check_handoff = |name: &str, conv: DayCountConvention, start: &str, first: &str, over: &str, checks: &[&str], extra_deps: Vec<ServicingDeposit>, extra_changes: Vec<ServicingChange>| {
        for &day in checks {
            let mut whole = base_loan(BillingModel::MonthlyOnBalance);
            whole.id = format!("HO-{name}-{day}");
            whole.start_date = start.into();
            whole.first_due_date = Some(first.into());
            whole.snapshot_date = day.into();
            whole.contract_payment_cents = None;
            whole.convention = conv;
            whole.partial_months = PartialMonthRule::ByDays;
            whole.deposits = extra_deps.clone();
            whole.changes = extra_changes.clone();
            let second = handoff(&whole, over);
            let rw = evaluate_servicing_loan(&whole).unwrap();
            let rs = evaluate_servicing_loan(&second).unwrap();
            assert_eq!(rs.summary.payoff_quote_cents, rw.summary.payoff_quote_cents, "{name} payoff on {day} (over {over})");
            assert_eq!(rs.summary.accrued_interest_to_snapshot_cents, rw.summary.accrued_interest_to_snapshot_cents, "{name} accrued on {day} (over {over})");
            assert_certified(&whole);
            assert_certified(&second);
        }
    };

    // (a) BY_DAYS extra principal on Feb 10 (28d Feb, ACTUAL_365) -> hand-off Feb 20 -> check Feb 25 (incomplete) and Mar 1 / Mar 15 (complete)
    let feb_extra = vec![ServicingDeposit {
        id: "xp".into(),
        effective_date: "2026-02-10".into(),
        amount_cents: 50_000,
        apply_to: vec!["PRINCIPAL".into()],
        ..Default::default()
    }];
    check_handoff(
        "feb-extra-365",
        DayCountConvention::Actual365,
        "2026-02-01",
        "2026-03-01",
        "2026-02-20",
        &["2026-02-25", "2026-03-01", "2026-03-15"],
        feb_extra.clone(),
        vec![],
    );
    // Double hand-off: Feb 12 -> Feb 20 -> Feb 25 / Mar 15
    for day in ["2026-02-25", "2026-03-01", "2026-03-15"] {
        let mut whole = base_loan(BillingModel::MonthlyOnBalance);
        whole.start_date = "2026-02-01".into();
        whole.first_due_date = Some("2026-03-01".into());
        whole.snapshot_date = day.into();
        whole.contract_payment_cents = None;
        whole.convention = DayCountConvention::Actual365;
        whole.partial_months = PartialMonthRule::ByDays;
        whole.deposits = feb_extra.clone();
        let h1 = handoff(&whole, "2026-02-12");
        let h2 = handoff(&h1, "2026-02-20");
        assert_eq!(
            evaluate_servicing_loan(&h2).unwrap().summary.payoff_quote_cents,
            evaluate_servicing_loan(&whole).unwrap().summary.payoff_quote_cents,
            "double handoff payoff on {day}"
        );
        assert_certified(&h2);
    }
    // Post-handoff ACCRUAL_SUSPEND on Feb 25 inside a split non-suspended hand-off
    check_handoff(
        "feb-extra-post-susp",
        DayCountConvention::Actual365,
        "2026-02-01",
        "2026-03-01",
        "2026-02-20",
        &["2026-02-26", "2026-03-01", "2026-03-15"],
        feb_extra,
        vec![ServicingChange::AccrualSuspend {
            id: "s".into(),
            effective_date: "2026-02-25".into(),
            entered_date: None,
            reason: String::new(),
        }],
    );

    // (a2) 31-day March, ACTUAL_360
    check_handoff(
        "mar-extra-360",
        DayCountConvention::Actual360,
        "2026-03-01",
        "2026-04-01",
        "2026-03-20",
        &["2026-03-25", "2026-04-01", "2026-04-15"],
        vec![ServicingDeposit {
            id: "xp".into(),
            effective_date: "2026-03-10".into(),
            amount_cents: 50_000,
            apply_to: vec!["PRINCIPAL".into()],
            ..Default::default()
        }],
        vec![],
    );

    // (b) Mid-month RATE change (BY_DAYS) on Feb 10 -> hand-off Feb 20 -> check Feb 25 and Mar 15
    check_handoff(
        "feb-rate-365",
        DayCountConvention::Actual365,
        "2026-02-01",
        "2026-03-01",
        "2026-02-20",
        &["2026-02-25", "2026-03-01", "2026-03-15"],
        vec![],
        vec![ServicingChange::Rate {
            id: "rc".into(),
            effective_date: "2026-02-10".into(),
            entered_date: None,
            annual_rate_bps: 1800,
            annual_rate_pct: Some(18.0),
            until: None,
            payment: twinpencils_core::servicing::RateChangePaymentRule::Keep,
            first_due_date: None,
            ignore_floor: false,
            ignore_cap: false,
        }],
    );

    // (c1) ACCRUAL_SUSPEND Feb 5 -> Mar 5 (still suspended at hand-off Feb 20)
    check_handoff(
        "feb-susp-across",
        DayCountConvention::Actual365,
        "2026-02-01",
        "2026-03-01",
        "2026-02-20",
        &["2026-02-25", "2026-03-01", "2026-03-15"],
        vec![],
        vec![
            ServicingChange::AccrualSuspend { id: "s".into(), effective_date: "2026-02-05".into(), entered_date: None, reason: String::new() },
            ServicingChange::AccrualResume { id: "r".into(), effective_date: "2026-03-05".into(), entered_date: None, reason: String::new() },
        ],
    );

    // (c2) ACCRUAL_SUSPEND Feb 5 -> Feb 15 (already resumed before hand-off Feb 20)
    check_handoff(
        "feb-susp-resumed",
        DayCountConvention::Actual365,
        "2026-02-01",
        "2026-03-01",
        "2026-02-20",
        &["2026-02-25", "2026-03-01", "2026-03-15"],
        vec![],
        vec![
            ServicingChange::AccrualSuspend { id: "s".into(), effective_date: "2026-02-05".into(), entered_date: None, reason: String::new() },
            ServicingChange::AccrualResume { id: "r".into(), effective_date: "2026-02-15".into(), entered_date: None, reason: String::new() },
        ],
    );

    // Negative validation test for opening.currentPeriodPreSplitWholeShareInterestCents
    for bad_val in [-1i64, twinpencils_core::MAX_MONETARY_CENTS + 1] {
        let mut l = base_mob(DayCountConvention::Actual365, "2026-03-01");
        l.start_date = "2026-02-20".into();
        l.opening = Some(twinpencils_core::servicing::ServicingOpeningState {
            as_of: "2026-02-20".into(),
            principal_cents: 1_000_000,
            next_due_date: "2026-03-01".into(),
            payments_left: 12,
            current_period_split_date: Some("2026-02-20".into()),
            current_period_pre_split_interest_cents: Some(1_000),
            current_period_pre_split_whole_share_interest_cents: Some(bad_val),
            ..Default::default()
        });
        assert!(
            evaluate_servicing_loan(&l).is_err(),
            "expected error for currentPeriodPreSplitWholeShareInterestCents={bad_val}"
        );
    }

    // (d) Mid-month RATE change dated ON the hand-off date itself (2026-02-20)
    check_handoff(
        "feb-rate-on-handoff",
        DayCountConvention::Actual365,
        "2026-02-01",
        "2026-03-01",
        "2026-02-20",
        &["2026-02-25", "2026-03-01", "2026-03-15"],
        vec![],
        vec![ServicingChange::Rate {
            id: "rc_on".into(),
            effective_date: "2026-02-20".into(),
            entered_date: None,
            annual_rate_bps: 1800,
            annual_rate_pct: Some(18.0),
            until: None,
            payment: twinpencils_core::servicing::RateChangePaymentRule::Keep,
            first_due_date: None,
            ignore_floor: false,
            ignore_cap: false,
        }],
    );

    // (e) Post-payoff MOB reopen regressions (issue_153_suite shapes: same-month 976, cross-month 30d 739, cross-month 31d 874)
    let reopen_976: ServicingLoanInput = serde_json::from_str(
        r#"{"id":"reopen-976","name":"reopen-976","description":"","startDate":"2025-01-01","snapshotDate":"2025-04-10","asKnownOnDate":null,"principalCents":973222,"annualRateBps":1329,"annualRatePct":13.29,"termMonths":12,"termExtensionMonths":0,"originationFeeCents":0,"originationFeeRebateMethod":"NONE","contractPaymentCents":null,"billingModel":"MONTHLY_ON_BALANCE","allocationStrategy":"FIFO","convention":"ACTUAL_ACTUAL","roundingMode":"ROUND_HALF_UP","customWaterfall":[],"waterfallScope":null,"earlyInstallments":"ON_RECEIPT","smallBalanceCents":0,"delinquencyThresholdCents":0,"feesCountTowardDelinquency":false,"rateOverrides":[],"paymentOverrides":[],"balanceModifications":[],"perTermFees":[],"fees":[],"interestAdjustments":[],"interestAdjustmentCreditToPrincipal":false,"changes":[],"opening":null,"deposits":[{"id":"P0","effectiveDate":"2025-02-07","enteredDate":null,"clearingDate":null,"returnedDate":null,"returnEnteredDate":null,"amountCents":88084,"channel":"","active":true,"isAdhocRefund":false,"refunds":[],"note":"","applyTo":[],"excessTo":null,"earlyPaymentWindowDays":null,"extraPrincipalRule":null},{"id":"payoff","effectiveDate":"2025-03-15","enteredDate":null,"clearingDate":null,"returnedDate":null,"returnEnteredDate":null,"amountCents":910589,"channel":"","active":true,"isAdhocRefund":false,"refunds":[{"id":"back","effectiveDate":"2025-03-16","enteredDate":null,"amountCents":83356,"reason":"","mode":"CASH_REFUND"}],"note":"","applyTo":[],"excessTo":null,"earlyPaymentWindowDays":null,"extraPrincipalRule":null}],"paymentFrequency":"MONTHLY","interestOnlyPeriods":0,"balloonPaymentCents":null,"rateFloorBps":null,"rateCapBps":null,"skippedPeriods":[],"dueDateOverrides":[],"convertExcessToPrincipal":true,"preBillDays":0,"earlyPaymentWindowDays":null,"partialMonths":"BY_DAYS","creditUnusedDaysOnPayoff":false,"interestRoundingRule":"PER_PAYMENT","firstDueDate":null,"dueDay":null,"dueDays":null,"recalculateAfterInterestOnly":false,"lateFeeRule":null,"amountsAsked":[],"include":null,"regularPaymentsCountFrom":"RECEIVED"}"#,
    )
    .unwrap();
    let reopen_739: ServicingLoanInput = serde_json::from_str(
        r#"{"id":"reopen-739","name":"reopen-739","description":"","startDate":"2026-01-05","snapshotDate":"2026-06-15","asKnownOnDate":null,"principalCents":945437,"annualRateBps":2214,"annualRatePct":22.14,"termMonths":16,"termExtensionMonths":0,"originationFeeCents":0,"originationFeeRebateMethod":"NONE","contractPaymentCents":null,"billingModel":"MONTHLY_ON_BALANCE","allocationStrategy":"FIFO","convention":"ACTUAL_365","roundingMode":"ROUND_HALF_UP","customWaterfall":[],"waterfallScope":null,"earlyInstallments":"ON_RECEIPT","smallBalanceCents":0,"delinquencyThresholdCents":0,"feesCountTowardDelinquency":false,"rateOverrides":[],"paymentOverrides":[],"balanceModifications":[],"perTermFees":[],"fees":[],"interestAdjustments":[],"interestAdjustmentCreditToPrincipal":false,"changes":[],"opening":null,"deposits":[{"id":"P0","effectiveDate":"2026-02-11","enteredDate":null,"clearingDate":null,"returnedDate":null,"returnEnteredDate":null,"amountCents":70563,"channel":"","active":true,"isAdhocRefund":false,"refunds":[],"note":"","applyTo":[],"excessTo":null,"earlyPaymentWindowDays":null,"extraPrincipalRule":null},{"id":"payoff","effectiveDate":"2026-03-27","enteredDate":null,"clearingDate":null,"returnedDate":null,"returnEnteredDate":null,"amountCents":920898,"channel":"","active":true,"isAdhocRefund":false,"refunds":[{"id":"back","effectiveDate":"2026-05-04","enteredDate":null,"amountCents":90844,"reason":"","mode":"CASH_REFUND"}],"note":"","applyTo":[],"excessTo":null,"earlyPaymentWindowDays":null,"extraPrincipalRule":null},{"id":"autopay","effectiveDate":"2026-04-09","enteredDate":null,"clearingDate":null,"returnedDate":null,"returnEnteredDate":null,"amountCents":59983,"channel":"","active":true,"isAdhocRefund":false,"refunds":[],"note":"","applyTo":[],"excessTo":null,"earlyPaymentWindowDays":null,"extraPrincipalRule":null}],"paymentFrequency":"MONTHLY","interestOnlyPeriods":0,"balloonPaymentCents":null,"rateFloorBps":null,"rateCapBps":null,"skippedPeriods":[],"dueDateOverrides":[],"convertExcessToPrincipal":true,"preBillDays":0,"earlyPaymentWindowDays":null,"partialMonths":"BY_DAYS","creditUnusedDaysOnPayoff":false,"interestRoundingRule":"PER_PAYMENT","firstDueDate":null,"dueDay":null,"dueDays":null,"recalculateAfterInterestOnly":false,"lateFeeRule":null,"amountsAsked":[],"include":null,"regularPaymentsCountFrom":"RECEIVED"}"#,
    )
    .unwrap();
    let reopen_874: ServicingLoanInput = serde_json::from_str(
        r#"{"id":"reopen-874","name":"reopen-874","description":"","startDate":"2026-01-05","snapshotDate":"2026-08-10","asKnownOnDate":null,"principalCents":2344439,"annualRateBps":937,"annualRatePct":9.37,"termMonths":10,"termExtensionMonths":0,"originationFeeCents":0,"originationFeeRebateMethod":"NONE","contractPaymentCents":267755,"billingModel":"MONTHLY_ON_BALANCE","allocationStrategy":"FIFO","convention":"ACTUAL_365","roundingMode":"ROUND_HALF_UP","customWaterfall":[],"waterfallScope":null,"earlyInstallments":"ON_RECEIPT","smallBalanceCents":0,"delinquencyThresholdCents":0,"feesCountTowardDelinquency":false,"rateOverrides":[],"paymentOverrides":[],"balanceModifications":[],"perTermFees":[],"fees":[],"interestAdjustments":[],"interestAdjustmentCreditToPrincipal":false,"changes":[],"opening":null,"deposits":[{"id":"P0","effectiveDate":"2026-02-11","enteredDate":null,"clearingDate":null,"returnedDate":null,"returnEnteredDate":null,"amountCents":239652,"channel":"","active":true,"isAdhocRefund":false,"refunds":[],"note":"","applyTo":[],"excessTo":null,"earlyPaymentWindowDays":null,"extraPrincipalRule":null},{"id":"P1","effectiveDate":"2026-03-06","enteredDate":null,"clearingDate":null,"returnedDate":null,"returnEnteredDate":null,"amountCents":242899,"channel":"","active":true,"isAdhocRefund":false,"refunds":[],"note":"","applyTo":[],"excessTo":null,"earlyPaymentWindowDays":null,"extraPrincipalRule":null},{"id":"P2","effectiveDate":"2026-04-05","enteredDate":null,"clearingDate":null,"returnedDate":null,"returnEnteredDate":null,"amountCents":245327,"channel":"","active":true,"isAdhocRefund":false,"refunds":[],"note":"","applyTo":[],"excessTo":null,"earlyPaymentWindowDays":null,"extraPrincipalRule":null},{"id":"payoff","effectiveDate":"2026-05-10","enteredDate":null,"clearingDate":null,"returnedDate":null,"returnEnteredDate":null,"amountCents":1681839,"channel":"","active":true,"isAdhocRefund":false,"refunds":[{"id":"back","effectiveDate":"2026-06-30","enteredDate":null,"amountCents":149571,"reason":"","mode":"CASH_REFUND"}],"note":"","applyTo":[],"excessTo":null,"earlyPaymentWindowDays":null,"extraPrincipalRule":null}],"paymentFrequency":"MONTHLY","interestOnlyPeriods":0,"balloonPaymentCents":null,"rateFloorBps":null,"rateCapBps":null,"skippedPeriods":[],"dueDateOverrides":[],"convertExcessToPrincipal":true,"preBillDays":0,"earlyPaymentWindowDays":null,"partialMonths":"BY_DAYS","creditUnusedDaysOnPayoff":false,"interestRoundingRule":"PER_PAYMENT","firstDueDate":null,"dueDay":null,"dueDays":null,"recalculateAfterInterestOnly":false,"lateFeeRule":null,"amountsAsked":[],"include":null,"regularPaymentsCountFrom":"RECEIVED"}"#,
    )
    .unwrap();
    for reopen_loan in [reopen_976, reopen_739, reopen_874] {
        assert_certified(&reopen_loan);
    }
}
