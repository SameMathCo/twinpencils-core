//! Comprehensive regression, boundary, control, and tamper-killer tests for GitHub issues #267–#276.

use twinpencils_core::calendar::DayCountConvention;
use twinpencils_core::date::Ymd;
use twinpencils_core::dsi::{evaluate_dsi_three_view, DsiReamortInput, DsiReceipt};
use twinpencils_core::fee_ledger::{
    replay_fee_ledger, FeeCalculationRule, FeeLedgerContract, FeeLedgerEvent, FeeLedgerInput,
    FeeRuleDefinition,
};
use twinpencils_core::fixed_monthly::{
    calculate_fixed_monthly_value, try_build_fixed_monthly_schedule, FixedMonthlyOutcome,
};
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{
    evaluate_servicing_loan, AllocationStrategy, BillingModel, LateFeeCalcMode,
    ModifyPastDueBillsRule, ModifyUnpaidInterestRule, ServicingChange, ServicingDeposit,
    ServicingLateFeeCalculation, ServicingLateFeeRule, ServicingLoanInput, ServicingRefund,
};

fn late_fee_rule_15_grace_5() -> FeeRuleDefinition {
    FeeRuleDefinition {
        code: "LATE".into(),
        label: "Late".into(),
        category: "DELINQUENCY".into(),
        policy: "PERMIT".into(),
        calculation: FeeCalculationRule {
            mode: "FLAT_CENTS".into(),
            flat_cents: Some(1_500),
            rate_bps: None,
            min_cents: None,
            max_cents: None,
            tiers: None,
        },
        grace_days: Some(5),
        anti_pyramiding: Some(true),
        capitalizes_to_principal: false,
        accrues_interest: false,
        max_occurrences_per_period: None,
        max_occurrences_lifetime: None,
        exempt_channels: None,
        description: None,
    }
}

fn auto_late_fee_rule(apply_to_loan: bool) -> ServicingLateFeeRule {
    ServicingLateFeeRule {
        grace_days: 5,
        calculation: ServicingLateFeeCalculation {
            mode: LateFeeCalcMode::FlatCents,
            flat_cents: Some(1_500),
            ..Default::default()
        },
        apply_to_loan,
        anti_pyramiding: true,
        assess_while_suspended: false,
        assess_on_skipped: false,
        extend_grace_to_business_day: false,
        holiday_calendar: None,
        custom_holidays: Vec::new(),
        max_occurrences_per_period: 1,
    }
}

#[test]
fn issue_267_amortized_post_maturity_late_fee_displaced_principal_and_tamper_killer() {
    for model in [
        BillingModel::Amortized,
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
    ] {
        let base = ServicingLoanInput {
            id: "A267".into(),
            name: "A".into(),
            billing_model: model,
            start_date: "2026-01-01".into(),
            snapshot_date: "2026-03-09".into(),
            principal_cents: 20_000,
            annual_rate_bps: 0,
            term_months: 2,
            convention: DayCountConvention::Thirty360,
            rounding_mode: RoundingMode::RoundHalfEven,
            allocation_strategy: AllocationStrategy::Fifo,
            late_fee_rule: Some(auto_late_fee_rule(true)),
            deposits: vec![
                ServicingDeposit {
                    id: "one".into(),
                    effective_date: "2026-02-08".into(),
                    amount_cents: 10_000,
                    ..Default::default()
                },
                ServicingDeposit {
                    id: "two".into(),
                    effective_date: "2026-03-08".into(),
                    amount_cents: 11_499,
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let rep = evaluate_servicing_loan(&base).unwrap();
        let listed: i64 = rep.bills.iter().map(|b| b.remaining_due_cents).sum();
        assert_eq!(rep.summary.total_paid_fees_cents, 3_000, "{model:?}");
        assert_eq!(rep.summary.remaining_principal_cents, 1_501, "{model:?}");
        assert_eq!(rep.summary.payoff_quote_cents, 1_501, "{model:?}");
        assert_eq!(rep.bills[0].remaining_due_cents, 0, "{model:?}");
        assert_eq!(rep.bills[1].remaining_due_cents, 1_501, "{model:?}");
        assert_eq!(listed, 1_501, "{model:?}");
        let cert = certify_servicing_loan(&base).unwrap();
        assert_eq!(cert.status, "CERTIFIED", "{model:?}: {:?}", cert.invariants);
        assert!(cert.closure_checked, "{model:?}");

        // Paying the listed amount closes the loan cleanly at $0.00.
        let mut paid_off = base.clone();
        paid_off.deposits.push(ServicingDeposit {
            id: "three".into(),
            effective_date: "2026-03-09".into(),
            amount_cents: listed,
            ..Default::default()
        });
        let po_rep = evaluate_servicing_loan(&paid_off).unwrap();
        assert!(po_rep.highlights.is_paid_in_full, "{model:?}");
        assert_eq!(po_rep.summary.remaining_principal_cents, 0, "{model:?}");
        assert_eq!(po_rep.summary.payoff_quote_cents, 0, "{model:?}");
        assert_eq!(
            certify_servicing_loan(&paid_off).unwrap().status,
            "CERTIFIED",
            "{model:?}"
        );

        // Tamper-killer: reverting bill #2 back to 1¢ must FAIL INV_SCHEDULE_CONSERVATION.
        if model == BillingModel::Amortized {
            let mut tampered = rep.clone();
            tampered.bills[1].remaining_due_cents = 1;
            tampered.bills[1].total_due_cents = 10_000;
            tampered.bills[1].scheduled_principal_cents = 10_000;
            let tcert = verify_servicing_report_invariants(&base, &tampered).unwrap();
            assert_ne!(
                tcert.status, "CERTIFIED",
                "Tampered AMORTIZED report omitting fee-displaced principal must fail certification"
            );
            assert!(
                tcert
                    .invariants
                    .iter()
                    .any(|inv| inv.id == "INV_SCHEDULE_CONSERVATION" && !inv.passed),
                "{:?}",
                tcert.invariants
            );
        }
    }

    // Positive-rate (12%) sibling check + applyToLoan: false control.
    let pos_rate = ServicingLoanInput {
        id: "A267P".into(),
        name: "A".into(),
        billing_model: BillingModel::Amortized,
        start_date: "2026-01-01".into(),
        snapshot_date: "2026-03-09".into(),
        principal_cents: 20_000,
        annual_rate_bps: 1200,
        term_months: 2,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfEven,
        allocation_strategy: AllocationStrategy::Fifo,
        late_fee_rule: Some(auto_late_fee_rule(true)),
        deposits: vec![
            ServicingDeposit {
                id: "one".into(),
                effective_date: "2026-02-08".into(),
                amount_cents: 10_150,
                ..Default::default()
            },
            ServicingDeposit {
                id: "two".into(),
                effective_date: "2026-03-08".into(),
                amount_cents: 11_650,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    assert_eq!(certify_servicing_loan(&pos_rate).unwrap().status, "CERTIFIED");

    let mut no_apply = pos_rate.clone();
    no_apply.late_fee_rule = Some(auto_late_fee_rule(false));
    assert_eq!(certify_servicing_loan(&no_apply).unwrap().status, "CERTIFIED");
    assert_eq!(evaluate_servicing_loan(&no_apply).unwrap().summary.total_paid_fees_cents, 0);
}

#[test]
fn issue_268_amortized_post_maturity_handoff_no_interest_double_count() {
    for (label, apply_to) in [
        ("principal_first", vec!["PRINCIPAL".to_string()]),
        ("interest_first", vec!["INTEREST".to_string()]),
        ("default", Vec::new()),
    ] {
        for model in [
            BillingModel::Amortized,
            BillingModel::DailySimpleInterest,
            BillingModel::MonthlyOnBalance,
        ] {
            let full = ServicingLoanInput {
                id: "A268".into(),
                name: "A".into(),
                billing_model: model,
                start_date: "2026-01-01".into(),
                snapshot_date: "2026-04-01".into(),
                principal_cents: 100_000,
                annual_rate_bps: 1200,
                term_months: 1,
                convention: DayCountConvention::Thirty360,
                rounding_mode: RoundingMode::RoundHalfEven,
                allocation_strategy: if apply_to.is_empty() {
                    AllocationStrategy::Fifo
                } else {
                    AllocationStrategy::CustomOrder
                },
                custom_waterfall: apply_to.clone(),
                deposits: vec![ServicingDeposit {
                    id: "p".into(),
                    effective_date: "2026-03-01".into(),
                    amount_cents: 20_000,
                    apply_to: apply_to.clone(),
                    ..Default::default()
                }],
                ..Default::default()
            };
            let uninterrupted = evaluate_servicing_loan(&full).unwrap();
            assert_eq!(
                certify_servicing_loan(&full).unwrap().status,
                "CERTIFIED",
                "{label} {model:?}"
            );

            for cut in ["2026-03-01", "2026-03-15"] {
                let mut part = full.clone();
                part.snapshot_date = cut.into();
                let snap = evaluate_servicing_loan(&part).unwrap().closing_snapshot;
                let mut resumed_in = full.clone();
                resumed_in.opening = Some(snap.clone());
                resumed_in.start_date = snap.as_of.clone();
                resumed_in.principal_cents = snap.principal_cents;
                resumed_in.term_months = snap.payments_left;
                resumed_in.deposits = Vec::new();
                let resumed = evaluate_servicing_loan(&resumed_in).unwrap();
                assert_eq!(
                    resumed.summary.payoff_quote_cents,
                    uninterrupted.summary.payoff_quote_cents,
                    "{label} {model:?} cut={cut} payoff"
                );
                assert_eq!(
                    resumed.summary.remaining_principal_cents,
                    uninterrupted.summary.remaining_principal_cents,
                    "{label} {model:?} cut={cut} prin"
                );
                assert_eq!(
                    certify_servicing_loan(&resumed_in).unwrap().status,
                    "CERTIFIED",
                    "{label} {model:?} cut={cut} cert"
                );

                // Exact reported #268 AMORTIZED principal-first value: $828.00 (not $838.00).
                if label == "principal_first" && model == BillingModel::Amortized && cut == "2026-03-01" {
                    let cs_int = snap.unpaid_interest_cents
                        + snap
                            .unpaid_bills
                            .iter()
                            .filter_map(|u| u.remaining_interest_cents)
                            .sum::<i64>();
                    assert_eq!(cs_int, 2_000, "billed + unbilled interest must equal $20 without double-counting");
                    assert_eq!(resumed.summary.payoff_quote_cents, 82_800);
                }
            }
        }
    }
}

#[test]
fn issue_269_amortized_near_payoff_handoff_uses_actual_remaining_principal() {
    for (term_months, cut_dates) in [
        (2u32, vec!["2026-02-01", "2026-02-15"]),
        (3u32, vec!["2026-02-01", "2026-02-15"]),
    ] {
        let full = ServicingLoanInput {
            id: "A269".into(),
            name: "A".into(),
            billing_model: BillingModel::Amortized,
            start_date: "2026-01-01".into(),
            snapshot_date: "2026-04-01".into(),
            principal_cents: 100_000,
            annual_rate_bps: 1200,
            term_months,
            convention: DayCountConvention::Thirty360,
            rounding_mode: RoundingMode::RoundHalfEven,
            allocation_strategy: AllocationStrategy::Fifo,
            deposits: vec![ServicingDeposit {
                id: "p".into(),
                effective_date: "2026-02-01".into(),
                amount_cents: 100_000,
                ..Default::default()
            }],
            ..Default::default()
        };
        let uninterrupted = evaluate_servicing_loan(&full).unwrap();
        assert_eq!(certify_servicing_loan(&full).unwrap().status, "CERTIFIED");

        for cut in cut_dates {
            let mut part = full.clone();
            part.snapshot_date = cut.into();
            let snap = evaluate_servicing_loan(&part).unwrap().closing_snapshot;
            assert_eq!(
                snap.scheduled_principal_cents, None,
                "term={term_months} cut={cut}: stale scheduledPrincipalCents must not be emitted after near_payoff"
            );
            assert_eq!(snap.current_period_scheduled_interest_cents, None);
            for end in ["2026-03-01", "2026-03-15", "2026-04-01", "2026-05-01"] {
                let mut u_in = full.clone();
                u_in.snapshot_date = end.into();
                let u = evaluate_servicing_loan(&u_in).unwrap();

                let mut r_in = full.clone();
                r_in.snapshot_date = end.into();
                r_in.opening = Some(snap.clone());
                r_in.start_date = snap.as_of.clone();
                r_in.principal_cents = snap.principal_cents;
                r_in.term_months = snap.payments_left;
                r_in.deposits = Vec::new();
                let r = evaluate_servicing_loan(&r_in).unwrap();
                assert_eq!(
                    r.summary.payoff_quote_cents, u.summary.payoff_quote_cents,
                    "term={term_months} cut={cut} end={end} payoff"
                );
                if end == "2026-03-01" {
                    assert_eq!(
                        r.bills.iter().rev().find(|b| b.total_due_cents > 0).map(|b| b.total_due_cents),
                        u.bills.iter().rev().find(|b| b.total_due_cents > 0).map(|b| b.total_due_cents),
                        "term={term_months} cut={cut} end={end} last non-zero bill"
                    );
                }
                assert_eq!(
                    certify_servicing_loan(&r_in).unwrap().status,
                    "CERTIFIED",
                    "term={term_months} cut={cut} end={end} cert"
                );
                if term_months == 2 && end == "2026-03-01" {
                    assert_eq!(r.summary.payoff_quote_cents, 1_010);
                }
                if term_months == 2 && end == "2026-04-01" {
                    assert_eq!(r.summary.payoff_quote_cents, 1_020);
                }
            }
        }
        let _ = uninterrupted;
    }
}

#[test]
fn issue_270_closing_snapshot_unpaid_bills_consistent_after_forecast_and_tamper_killer() {
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        let full = ServicingLoanInput {
            id: "A270".into(),
            name: "A".into(),
            billing_model: model,
            start_date: "2026-01-01".into(),
            snapshot_date: "2026-03-01".into(),
            principal_cents: 100_000,
            annual_rate_bps: 1200,
            term_months: 2,
            convention: DayCountConvention::Thirty360,
            rounding_mode: RoundingMode::RoundHalfEven,
            allocation_strategy: AllocationStrategy::Fifo,
            deposits: vec![ServicingDeposit {
                id: "p".into(),
                effective_date: "2026-02-01".into(),
                amount_cents: 100_000,
                apply_to: vec!["PRINCIPAL".to_string()],
                ..Default::default()
            }],
            ..Default::default()
        };
        let rep = evaluate_servicing_loan(&full).unwrap();
        let snap = rep.closing_snapshot.clone();
        let sum_cs_rp: i64 = snap
            .unpaid_bills
            .iter()
            .filter_map(|u| u.remaining_principal_cents)
            .sum();
        assert!(
            sum_cs_rp <= snap.principal_cents,
            "{model:?}: sum_cs_rp={sum_cs_rp} > cs.principal={}",
            snap.principal_cents
        );
        assert_eq!(certify_servicing_loan(&full).unwrap().status, "CERTIFIED", "{model:?}");

        assert_eq!(snap.principal_cents, 0, "{model:?}");
        assert_eq!(snap.unpaid_bills.len(), 1, "{model:?}");
        assert_eq!(snap.unpaid_bills[0].remaining_cents, 1_000, "{model:?}");
        assert_eq!(snap.unpaid_bills[0].remaining_principal_cents, Some(0), "{model:?}");
        assert_eq!(snap.unpaid_bills[0].remaining_interest_cents, Some(1_000), "{model:?}");

        // Resume at Apr 1 and Mar 15 payoff.
        let mut u_apr = full.clone();
        u_apr.snapshot_date = "2026-04-01".into();
        let u = evaluate_servicing_loan(&u_apr).unwrap();

        let mut r_in = u_apr.clone();
        r_in.opening = Some(snap.clone());
        r_in.start_date = snap.as_of.clone();
        r_in.principal_cents = snap.principal_cents;
        r_in.term_months = snap.payments_left;
        r_in.deposits = Vec::new();
        let r = evaluate_servicing_loan(&r_in).unwrap();
        assert_eq!(r.summary.payoff_quote_cents, u.summary.payoff_quote_cents, "{model:?}");
        assert_eq!(
            certify_servicing_loan(&r_in).unwrap().status,
            "CERTIFIED",
            "{model:?}"
        );

        // Tamper-killer: injecting principal onto closingSnapshot.unpaidBills when principalCents == 0 must FAIL.
        if model == BillingModel::DailySimpleInterest {
            let mut tampered = rep.clone();
            tampered.closing_snapshot.unpaid_bills[0].remaining_principal_cents = Some(1_000);
            tampered.closing_snapshot.unpaid_bills[0].remaining_interest_cents = Some(0);
            let tcert = verify_servicing_report_invariants(&full, &tampered).unwrap();
            assert_ne!(tcert.status, "CERTIFIED");
        }
    }
}

#[test]
fn issue_271_thirty_360_us_handoff_preserves_clamp_31st_across_all_18_cuts() {
    for model in [
        BillingModel::MonthlyOnBalance,
        BillingModel::DailySimpleInterest,
        BillingModel::Amortized,
    ] {
        let base = ServicingLoanInput {
            id: "A271".into(),
            name: "A".into(),
            billing_model: model,
            start_date: "2026-01-01".into(),
            snapshot_date: "2026-02-18".into(),
            principal_cents: 360_000,
            annual_rate_bps: 1000,
            term_months: 6,
            convention: DayCountConvention::Thirty360Us,
            rounding_mode: RoundingMode::RoundHalfEven,
            allocation_strategy: AllocationStrategy::Fifo,
            changes: vec![ServicingChange::Modify {
                id: "m1".into(),
                effective_date: "2026-01-31".into(),
                entered_date: None,
                first_due_date: "2026-02-25".into(),
                payments: Some(5),
                annual_rate_bps: None,
                annual_rate_pct: None,
                payment_cents: None,
                unpaid_interest: ModifyUnpaidInterestRule::Keep,
                past_due_bills: ModifyPastDueBillsRule::Keep,
                set_aside_cents: None,
                ignore_floor: false,
                ignore_cap: false,
                reason: String::new(),
            }],
            ..Default::default()
        };

        for end in ["2026-02-18", "2026-02-25", "2026-03-25"] {
            let mut u_in = base.clone();
            u_in.snapshot_date = end.into();
            let u = evaluate_servicing_loan(&u_in).unwrap();

            for day in 31u32..=48u32 {
                let cut = if day == 31 {
                    "2026-01-31".to_string()
                } else {
                    format!("2026-02-{:02}", day - 31)
                };
                let mut part = base.clone();
                part.snapshot_date = cut.clone();
                let snap = evaluate_servicing_loan(&part).unwrap().closing_snapshot;
                if end == "2026-02-18" && cut == "2026-01-31" {
                    assert_eq!(snap.current_period_clamp_31st, Some(false), "{model:?} cut={cut}");
                }
                let mut r_in = u_in.clone();
                r_in.opening = Some(snap.clone());
                r_in.start_date = snap.as_of.clone();
                r_in.principal_cents = snap.principal_cents;
                r_in.term_months = snap.payments_left;
                r_in.changes = Vec::new();
                r_in.deposits = Vec::new();
                let r = evaluate_servicing_loan(&r_in).unwrap();
                assert_eq!(
                    r.summary.payoff_quote_cents, u.summary.payoff_quote_cents,
                    "{model:?} cut={cut} end={end} payoff"
                );
                assert_eq!(
                    certify_servicing_loan(&r_in).unwrap().status,
                    "CERTIFIED",
                    "{model:?} cut={cut} end={end} cert"
                );
            }
        }
    }
}

#[test]
fn issue_272_dsi_three_view_conserves_partial_maturity_and_principal_only_interest() {
    // Exact #272 primary two-receipt case: $1,200 @ 12%, 3m, THIRTY_360, $400 Feb 1 + $100 Apr 1.
    let two_receipt = |feb_amt: i64, principal_only: bool| {
        evaluate_dsi_three_view(&DsiReamortInput {
            start_date: "2026-01-01".into(),
            as_of_date: "2026-04-01".into(),
            principal_cents: 120_000,
            annual_rate_bps: 1200,
            annual_rate_pct: None,
            term_months: 3,
            convention: DayCountConvention::Thirty360,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: Vec::new(),
            payments: vec![
                DsiReceipt {
                    id: "a".into(),
                    date: "2026-02-01".into(),
                    amount_cents: feb_amt,
                    principal_only,
                },
                DsiReceipt {
                    id: "b".into(),
                    date: "2026-04-01".into(),
                    amount_cents: 10_000,
                    ..Default::default()
                },
            ],
        })
        .unwrap()
    };

    let primary = two_receipt(40_000, false);
    assert_eq!(
        primary.rows.iter().map(|r| r.actual_interest_cents.unwrap_or(0)).collect::<Vec<_>>(),
        vec![2_003, 821, 0]
    );
    assert_eq!(
        primary.rows.iter().map(|r| r.re_amortized_interest_cents).collect::<Vec<_>>(),
        vec![2_003, 821, 0]
    );
    assert_eq!(primary.re_amortized_total_interest_cents, 2_824);
    assert_eq!(primary.rows.iter().map(|r| r.re_amortized_principal_cents).sum::<i64>(), 120_000);
    assert_eq!(primary.rows.last().unwrap().re_amortized_end_balance_cents, 0);
    assert!(primary.rows.iter().all(|r| r.re_amortized_dsi_days >= 0));

    // Exact #272 table values.
    for (feb_amt, exp_int) in [
        (39_000i64, 2_844i64),
        (40_000, 2_824),
        (40_802, 2_808),
        (40_803, 2_808),
        (41_000, 2_804),
    ] {
        let r = two_receipt(feb_amt, false);
        assert_eq!(r.re_amortized_total_interest_cents, exp_int, "feb={feb_amt}");
        assert_eq!(r.rows.iter().map(|x| x.re_amortized_principal_cents).sum::<i64>(), 120_000, "feb={feb_amt}");
        assert_eq!(r.rows.last().unwrap().re_amortized_end_balance_cents, 0, "feb={feb_amt}");
        assert!(r.rows.iter().all(|x| x.re_amortized_dsi_days >= 0), "feb={feb_amt}");
    }

    // Full 31-value $1 sweep ($380..=$410).
    for feb_amt in (38_000..=41_000).step_by(100) {
        let r = two_receipt(feb_amt, false);
        let paid_int: i64 = r.rows.iter().filter_map(|x| x.actual_interest_cents).sum();
        assert_eq!(
            r.re_amortized_total_interest_cents,
            paid_int.saturating_add(r.ending_unpaid_interest_cents),
            "feb={feb_amt}"
        );
        assert_eq!(r.rows.iter().map(|x| x.re_amortized_principal_cents).sum::<i64>(), 120_000, "feb={feb_amt}");
        assert_eq!(r.rows.last().unwrap().re_amortized_end_balance_cents, 0, "feb={feb_amt}");
        assert!(r.rows.iter().all(|x| x.re_amortized_dsi_days >= 0), "feb={feb_amt}");
    }

    // Exact #272 principalOnly control ($600 principalOnly Feb 1 + $100 Apr 1) and ordinary sibling.
    let po_two = two_receipt(60_000, true);
    assert_eq!(po_two.re_amortized_total_interest_cents, 2_400);
    assert_eq!(po_two.rows.iter().map(|x| x.re_amortized_principal_cents).sum::<i64>(), 120_000);
    assert_eq!(po_two.rows.last().unwrap().re_amortized_end_balance_cents, 0);
    assert!(po_two.rows.iter().all(|x| x.re_amortized_dsi_days >= 0));

    let ord_two = two_receipt(60_000, false);
    assert_eq!(ord_two.re_amortized_total_interest_cents, 2_424);
    assert_eq!(ord_two.rows.iter().map(|x| x.re_amortized_principal_cents).sum::<i64>(), 120_000);
    assert_eq!(ord_two.rows.last().unwrap().re_amortized_end_balance_cents, 0);

    // Sibling single-receipt maturity partial case: $1,000 @ 12%, 3m, ACTUAL_365, $100 on 2026-04-01.
    let rep = evaluate_dsi_three_view(&DsiReamortInput {
        start_date: "2026-01-01".into(),
        as_of_date: "2026-04-01".into(),
        principal_cents: 100_000,
        annual_rate_bps: 1200,
        annual_rate_pct: None,
        term_months: 3,
        convention: DayCountConvention::Actual365,
        rounding_mode: RoundingMode::RoundHalfEven,
        rate_changes: Vec::new(),
        payments: vec![DsiReceipt {
            id: "p1".into(),
            date: "2026-04-01".into(),
            amount_cents: 10_000,
            ..Default::default()
        }],
    })
    .unwrap();
    let paid_int_rep: i64 = rep.rows.iter().filter_map(|r| r.actual_interest_cents).sum();
    let sum_re_int: i64 = rep.rows.iter().map(|r| r.re_amortized_interest_cents).sum();
    let sum_re_prin: i64 = rep.rows.iter().map(|r| r.re_amortized_principal_cents).sum();
    assert_eq!(sum_re_int, paid_int_rep.saturating_add(rep.ending_unpaid_interest_cents));
    assert_eq!(sum_re_prin, 100_000);
    assert_eq!(rep.rows.last().unwrap().re_amortized_end_balance_cents, 0);
    assert!(rep.rows.iter().all(|r| r.re_amortized_dsi_days >= 0));

    // Sibling single-receipt principalOnly carries unpaid interest into View 3.
    let po = evaluate_dsi_three_view(&DsiReamortInput {
        start_date: "2026-01-01".into(),
        as_of_date: "2026-02-01".into(),
        principal_cents: 100_000,
        annual_rate_bps: 1200,
        annual_rate_pct: None,
        term_months: 3,
        convention: DayCountConvention::Actual365,
        rounding_mode: RoundingMode::RoundHalfEven,
        rate_changes: Vec::new(),
        payments: vec![DsiReceipt {
            id: "po1".into(),
            date: "2026-02-01".into(),
            amount_cents: 10_000,
            principal_only: true,
        }],
    })
    .unwrap();
    let po_re_int: i64 = po.rows.iter().map(|r| r.re_amortized_interest_cents).sum();
    assert_eq!(po.ending_unpaid_interest_cents, 1_019);
    assert!(po_re_int > po.ending_unpaid_interest_cents);
    assert_eq!(
        po.rows.iter().map(|r| r.re_amortized_principal_cents).sum::<i64>(),
        100_000
    );
    assert_eq!(po.rows.last().unwrap().re_amortized_end_balance_cents, 0);
}

#[test]
fn issue_273_fee_ledger_maturity_final_obligation_sweep() {
    let run = |principal_cents: i64, pmt: i64, last_cash: i64| {
        replay_fee_ledger(&FeeLedgerInput {
            version: "fee-ledger.v1".into(),
            loan_id: "A273".into(),
            as_of: "2026-04-07".into(),
            contract: FeeLedgerContract {
                start_date: "2026-01-01".into(),
                principal_cents,
                annual_rate_bps: 1200,
                annual_rate_pct: None,
                term_months: 3,
                waterfall: "INTEREST_FEES_PRINCIPAL".into(),
                fee_rules: vec![late_fee_rule_15_grace_5()],
            },
            events: vec![
                FeeLedgerEvent::Payment {
                    id: "p0".into(),
                    sequence: 1,
                    period: 1,
                    effective_date: "2026-02-01".into(),
                    amount_cents: pmt,
                    channel: None,
                },
                FeeLedgerEvent::Payment {
                    id: "p1".into(),
                    sequence: 2,
                    period: 2,
                    effective_date: "2026-03-01".into(),
                    amount_cents: pmt,
                    channel: None,
                },
                FeeLedgerEvent::Payment {
                    id: "p2".into(),
                    sequence: 3,
                    period: 3,
                    effective_date: "2026-04-01".into(),
                    amount_cents: last_cash,
                    channel: None,
                },
                FeeLedgerEvent::FeeAssess {
                    id: "F".into(),
                    sequence: 4,
                    period: 3,
                    effective_date: "2026-04-07".into(),
                    amount_cents: 1_500,
                    fee_code: "LATE".into(),
                    channel: None,
                    reason: None,
                },
            ],
        })
    };

    // Exact reported examples.
    assert_eq!(run(120_002, 40_803, 40_803)["status"], "CALCULATED");
    assert_eq!(run(120_002, 40_803, 40_804)["status"], "RULE_VIOLATION");
    assert_eq!(run(120_001, 40_803, 40_802)["status"], "CALCULATED");
    assert_eq!(run(120_000, 40_803, 40_801)["status"], "CALCULATED");

    // 600-case sweep ($1,197.00..=$1,202.99): 1¢ short ALWAYS allowed, exact & +1¢ ALWAYS blocked.
    for principal_cents in 119_700..=120_299 {
        let sched = try_build_fixed_monthly_schedule(Ymd::parse("2026-01-01").unwrap(), principal_cents, 1200, 3)
            .unwrap();
        let pmt = sched.regular_payment_cents;
        let last_due = sched.schedule.last().unwrap().payment_cents;
        assert_eq!(
            run(principal_cents, pmt, last_due - 1)["status"],
            "CALCULATED",
            "principal={principal_cents} 1¢ short must allow fee"
        );
        assert_eq!(
            run(principal_cents, pmt, last_due)["status"],
            "RULE_VIOLATION",
            "principal={principal_cents} exact must block fee"
        );
        assert_eq!(
            run(principal_cents, pmt, last_due + 1)["status"],
            "RULE_VIOLATION",
            "principal={principal_cents} +1¢ must block fee"
        );
    }
}

#[test]
fn issue_274_fee_ledger_dated_anti_pyramiding() {
    let run = |first: i64, p2s: Vec<(&str, i64)>| {
        let mut events = vec![
            FeeLedgerEvent::Payment {
                id: "p1".into(),
                sequence: 1,
                period: 1,
                effective_date: "2026-02-07".into(),
                amount_cents: first,
                channel: None,
            },
            FeeLedgerEvent::FeeAssess {
                id: "f1".into(),
                sequence: 2,
                period: 1,
                effective_date: "2026-02-08".into(),
                amount_cents: 1_500,
                fee_code: "LATE".into(),
                channel: None,
                reason: None,
            },
        ];
        let mut seq = 3;
        for (i, (d, amt)) in p2s.into_iter().enumerate() {
            events.push(FeeLedgerEvent::Payment {
                id: format!("p2_{i}"),
                sequence: seq,
                period: 2,
                effective_date: d.into(),
                amount_cents: amt,
                channel: None,
            });
            seq += 1;
        }
        events.push(FeeLedgerEvent::FeeAssess {
            id: "f2".into(),
            sequence: seq,
            period: 2,
            effective_date: "2026-03-08".into(),
            amount_cents: 1_500,
            fee_code: "LATE".into(),
            channel: None,
            reason: None,
        });
        replay_fee_ledger(&FeeLedgerInput {
            version: "fee-ledger.v1".into(),
            loan_id: "A274".into(),
            as_of: "2026-03-08".into(),
            contract: FeeLedgerContract {
                start_date: "2026-01-01".into(),
                principal_cents: 20_000,
                annual_rate_bps: 0,
                annual_rate_pct: None,
                term_months: 2,
                waterfall: "INTEREST_FEES_PRINCIPAL".into(),
                fee_rules: vec![late_fee_rule_15_grace_5()],
            },
            events,
        })
    };

    assert_eq!(run(10_000, vec![("2026-03-06", 11_500)])["code"], "GRACE_PERIOD_ACTIVE");
    assert_eq!(run(10_000, vec![("2026-03-07", 11_500)])["status"], "CALCULATED");
    assert_eq!(run(10_001, vec![("2026-03-06", 9_999)])["code"], "FEE_PYRAMIDING");
    assert_eq!(run(10_001, vec![("2026-03-07", 9_999)])["status"], "CALCULATED");
    // Partial $20 on Mar 6 + $95 late on Mar 7 -> NOT pyramiding!
    assert_eq!(
        run(10_000, vec![("2026-03-06", 2_000), ("2026-03-07", 9_500)])["status"],
        "CALCULATED"
    );
    // Split on-time $40 Mar 5 + $60 Mar 6 leaving $99.99 principal -> IS pyramiding!
    assert_eq!(
        run(10_001, vec![("2026-03-05", 4_000), ("2026-03-06", 5_999)])["code"],
        "FEE_PYRAMIDING"
    );
}

#[test]
fn issue_275_same_day_modify_forgive_and_refund_controls() {
    let back = "2026-02-04";
    for (rate, date, rule, exp) in [
        (1200i64, back, ModifyUnpaidInterestRule::Forgive, Some(([100_000, 100], [100_000, 1_100]))),
        (1200, back, ModifyUnpaidInterestRule::Keep, None),
        (1200, "2026-02-03", ModifyUnpaidInterestRule::Forgive, None),
        (1200, "2026-02-05", ModifyUnpaidInterestRule::Forgive, None),
        (0, back, ModifyUnpaidInterestRule::Forgive, None),
    ] {
        let eval = |returned: bool| {
            let r = evaluate_servicing_loan(&ServicingLoanInput {
                id: "A275".into(),
                name: "A".into(),
                start_date: "2026-01-01".into(),
                snapshot_date: back.into(),
                principal_cents: 100_000,
                annual_rate_bps: rate,
                term_months: 12,
                billing_model: BillingModel::DailySimpleInterest,
                convention: DayCountConvention::Thirty360,
                rounding_mode: RoundingMode::RoundHalfUp,
                allocation_strategy: AllocationStrategy::Fifo,
                deposits: vec![ServicingDeposit {
                    id: "p".into(),
                    effective_date: "2026-02-01".into(),
                    amount_cents: 1_000,
                    refunds: if returned {
                        vec![ServicingRefund {
                            id: "r".into(),
                            effective_date: back.into(),
                            amount_cents: 1_000,
                            mode: twinpencils_core::servicing::RefundMode::CashRefund,
                            ..Default::default()
                        }]
                    } else {
                        Vec::new()
                    },
                    ..Default::default()
                }],
                changes: vec![ServicingChange::Modify {
                    id: "m".into(),
                    effective_date: date.into(),
                    entered_date: None,
                    first_due_date: "2026-03-01".into(),
                    payments: Some(11),
                    annual_rate_bps: None,
                    annual_rate_pct: None,
                    payment_cents: None,
                    unpaid_interest: rule,
                    past_due_bills: ModifyPastDueBillsRule::Keep,
                    set_aside_cents: None,
                    ignore_floor: false,
                    ignore_cap: false,
                    reason: String::new(),
                }],
                ..Default::default()
            })
            .unwrap();
            [r.summary.payoff_quote_cents, r.summary.total_forgiven_cents]
        };
        let kept = eval(false);
        let given = eval(true);
        let jump = given[0] - kept[0];
        let forgiven_delta = given[1] - kept[1];
        if let Some((exp_k, exp_g)) = exp {
            assert_eq!(kept, exp_k);
            assert_eq!(given, exp_g);
            assert_eq!(jump + forgiven_delta, 1_000);
        } else {
            assert_eq!(forgiven_delta, 0);
            assert_eq!(jump, 1_000);
        }
    }
}

#[test]
fn issue_276_zero_rate_fixed_monthly_matches_contract_half_even() {
    for (p, exp_pmt, exp_sched) in [
        (120_000i64, 40_000i64, [40_000i64, 40_000, 40_000]),
        (120_001, 40_000, [40_000, 40_000, 40_001]),
        (120_002, 40_001, [40_001, 40_001, 40_000]),
    ] {
        let req = serde_json::json!({
            "version": "fixed-monthly.v1",
            "currency": "USD",
            "dayCount": "30E/360",
            "rounding": "HALF_EVEN",
            "startDate": "2026-01-01",
            "principalCents": p,
            "annualRateBps": 0,
            "termMonths": 3
        });
        let FixedMonthlyOutcome::Ok(resp) = calculate_fixed_monthly_value(&req) else {
            panic!("expected Ok for p={p}");
        };
        assert_eq!(resp.regular_payment_cents, exp_pmt, "p={p}");
        let sched: Vec<i64> = resp.schedule.iter().map(|r| r.payment_cents).collect();
        assert_eq!(sched, exp_sched, "p={p}");
        let sched2 = try_build_fixed_monthly_schedule(Ymd::parse("2026-01-01").unwrap(), p, 0, 3).unwrap();
        assert_eq!(sched2.regular_payment_cents, exp_pmt, "p={p}");
        assert_eq!(
            sched2.schedule.iter().map(|r| r.payment_cents).collect::<Vec<_>>(),
            exp_sched,
            "p={p}"
        );
    }
}

#[test]
fn amortized_post_modify_refund_unwinds_future_bill_before_earlier_excess_principal() {
    // Self-discovered SEED=2026122863 Law 3: AMORTIZED pre-MODIFY extra payment + post-MODIFY
    // duplicate payment where one copy is refunded with CASH_REFUND. Unearned future-bill cash
    // must unwind before stealing `ep`'s already-absorbed `excess_to_principal_cents`.
    let base = |model: BillingModel, deposits: Vec<ServicingDeposit>| ServicingLoanInput {
        id: "LAW3-2026122863".into(),
        name: "Law3".into(),
        start_date: "2025-05-04".into(),
        snapshot_date: "2025-10-25".into(),
        principal_cents: 340_000,
        annual_rate_bps: 1556,
        annual_rate_pct: Some(15.56),
        term_months: 9,
        contract_payment_cents: Some(40_324),
        billing_model: model,
        convention: DayCountConvention::Actual360,
        rounding_mode: RoundingMode::RoundHalfUp,
        allocation_strategy: AllocationStrategy::Fifo,
        changes: vec![ServicingChange::Modify {
            id: "md".into(),
            effective_date: "2025-08-22".into(),
            entered_date: None,
            first_due_date: "2025-10-04".into(),
            payments: Some(9),
            annual_rate_bps: None,
            annual_rate_pct: None,
            payment_cents: None,
            unpaid_interest: ModifyUnpaidInterestRule::Keep,
            past_due_bills: ModifyPastDueBillsRule::Keep,
            set_aside_cents: None,
            ignore_floor: false,
            ignore_cap: false,
            reason: String::new(),
        }],
        deposits,
        ..Default::default()
    };
    let dep = |id: &str, date: &str, amt: i64| ServicingDeposit {
        id: id.into(),
        effective_date: date.into(),
        amount_cents: amt,
        ..Default::default()
    };
    let with_refund = |mut d: ServicingDeposit| {
        d.refunds = vec![ServicingRefund {
            id: "back".into(),
            effective_date: "2025-10-07".into(),
            amount_cents: 26_606,
            mode: twinpencils_core::servicing::RefundMode::CashRefund,
            ..Default::default()
        }];
        d
    };

    let without_deps = vec![
        dep("P0", "2025-06-04", 40_324),
        dep("P1", "2025-07-04", 40_324),
        dep("ep", "2025-07-15", 50_000),
        dep("P2", "2025-10-04", 26_606),
    ];
    let without = evaluate_servicing_loan(&base(BillingModel::Amortized, without_deps.clone())).unwrap();
    assert_eq!(without.summary.payoff_quote_cents, 202_605);
    assert_eq!(without.summary.unearned_interest_paid_cents, 0);

    for on_first in [false, true] {
        let mut deps = without_deps.clone();
        if on_first {
            deps[3] = with_refund(deps[3].clone());
            deps.push(dep("again", "2025-10-04", 26_606));
        } else {
            deps.push(with_refund(dep("again", "2025-10-04", 26_606)));
        }
        let inp = base(BillingModel::Amortized, deps);
        let rep = evaluate_servicing_loan(&inp).unwrap();
        assert_eq!(
            rep.summary.payoff_quote_cents, without.summary.payoff_quote_cents,
            "on_first={on_first}"
        );
        assert_eq!(rep.summary.total_past_due_cents, 0, "on_first={on_first}");
        assert_eq!(rep.highlights.days_past_due, 0, "on_first={on_first}");
        assert_eq!(rep.summary.unearned_interest_paid_cents, 0, "on_first={on_first}");
        let ep_trace = rep.deposit_traces.iter().find(|t| t.deposit_id == "ep").unwrap();
        assert_eq!(ep_trace.refunded_cents, 0, "on_first={on_first}");
        assert_eq!(ep_trace.excess_to_principal_cents, 7_878, "on_first={on_first}");
        assert_eq!(
            certify_servicing_loan(&inp).unwrap().status,
            "CERTIFIED",
            "on_first={on_first}"
        );
    }

    // Sibling models on the same duplicate-after-MODIFY flow.
    for model in [BillingModel::DailySimpleInterest, BillingModel::MonthlyOnBalance] {
        let mut deps = without_deps.clone();
        deps.push(with_refund(dep("again", "2025-10-04", 26_606)));
        let inp = base(model, deps);
        let rep = evaluate_servicing_loan(&inp).unwrap();
        assert_eq!(rep.summary.total_past_due_cents, 0, "{model:?}");
        assert_eq!(rep.highlights.days_past_due, 0, "{model:?}");
        assert_eq!(certify_servicing_loan(&inp).unwrap().status, "CERTIFIED", "{model:?}");
    }

    // Control: convertExcessToPrincipal=true with no future bills paid — P2's excess-to-principal
    // still reverses before reopening P1's due Bill 1.
    let ctrl_in = ServicingLoanInput {
        id: "CTRL-EXCESS-BEFORE-DUE".into(),
        name: "Ctrl".into(),
        start_date: "2026-01-01".into(),
        snapshot_date: "2026-02-25".into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1200,
        term_months: 12,
        contract_payment_cents: Some(88_849),
        billing_model: BillingModel::Amortized,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfUp,
        allocation_strategy: AllocationStrategy::Fifo,
        convert_excess_to_principal: true,
        deposits: vec![
            ServicingDeposit {
                id: "P1".into(),
                effective_date: "2026-02-01".into(),
                amount_cents: 88_849,
                refunds: vec![ServicingRefund {
                    id: "r1".into(),
                    effective_date: "2026-02-10".into(),
                    amount_cents: 50_000,
                    mode: twinpencils_core::servicing::RefundMode::CashRefund,
                    ..Default::default()
                }],
                ..Default::default()
            },
            dep("P2", "2026-02-05", 50_000),
        ],
        ..Default::default()
    };
    let ctrl = evaluate_servicing_loan(&ctrl_in).unwrap();
    assert_eq!(ctrl.summary.total_past_due_cents, 0);
    assert_eq!(ctrl.highlights.days_past_due, 0);
    assert_eq!(certify_servicing_loan(&ctrl_in).unwrap().status, "CERTIFIED");
}
