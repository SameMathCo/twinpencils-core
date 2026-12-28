//! Comprehensive regression, edge-case, and tamper-killer tests for GitHub issues #249–#257.

use std::collections::HashMap;
use twinpencils_core::calendar::DayCountConvention;
use twinpencils_core::dsi::{
    evaluate_dsi_three_view, replay_dsi_loan, DsiInput, DsiReamortInput, DsiReceipt,
};
use twinpencils_core::fee_ledger::{
    replay_fee_ledger, FeeCalculationRule, FeeLedgerContract, FeeLedgerEvent, FeeLedgerInput,
    FeeRuleDefinition,
};
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{
    evaluate_servicing_loan, AllocationStrategy, BillingModel, LateFeeCalcMode, ServicingDeposit,
    ServicingLateFeeCalculation, ServicingLateFeeRule, ServicingLoanInput, ServicingRefund,
    ServicingReportSection,
};
use twinpencils_core::verify::{
    explain_loan_differences, verify_loan, verify_portfolio_values, Loan, LoanCase, LoanPayment,
    Posting, ServicingPostedPayment, ServicingVerifyCase,
};

#[test]
fn issue_249_post_maturity_rule_l1_handoff_matches_uninterrupted_dsi_and_mob() {
    for model in [BillingModel::DailySimpleInterest, BillingModel::MonthlyOnBalance] {
        let deps: Vec<ServicingDeposit> = (2..=7)
            .map(|m| ServicingDeposit {
                id: format!("D{m}"),
                effective_date: format!("2027-0{m}-01"),
                amount_cents: 16_000,
                ..Default::default()
            })
            .collect();
        let full = ServicingLoanInput {
            id: "A249".into(),
            name: "Synthetic".into(),
            start_date: "2027-01-01".into(),
            snapshot_date: "2028-03-01".into(),
            principal_cents: 100_000,
            term_months: 12,
            annual_rate_pct: Some(12.0),
            contract_payment_cents: Some(16_000),
            billing_model: model,
            convention: DayCountConvention::Actual365,
            allocation_strategy: AllocationStrategy::Fifo,
            rounding_mode: RoundingMode::RoundHalfUp,
            delinquency_threshold_pct_bps: Some(9000),
            late_fee_rule: Some(ServicingLateFeeRule {
                grace_days: 10,
                calculation: ServicingLateFeeCalculation {
                    mode: LateFeeCalcMode::FlatCents,
                    flat_cents: Some(1_500),
                    ..Default::default()
                },
                apply_to_loan: true,
                anti_pyramiding: true,
                assess_while_suspended: false,
                assess_on_skipped: false,
                extend_grace_to_business_day: false,
                holiday_calendar: None,
                custom_holidays: Vec::new(),
                max_occurrences_per_period: 1,
            }),
            deposits: deps,
            ..Default::default()
        };

        let uninterrupted = evaluate_servicing_loan(&full).unwrap();
        assert_eq!(certify_servicing_loan(&full).unwrap().status, "CERTIFIED");

        // Cut before, on, and after maturity (term's last due date is 2028-01-01).
        for cut in ["2027-12-15", "2028-01-01", "2028-01-02"] {
            let mut before = full.clone();
            before.snapshot_date = cut.into();
            let opening = evaluate_servicing_loan(&before).unwrap().closing_snapshot;
            let mut resumed_in = full.clone();
            resumed_in.opening = Some(opening.clone());
            resumed_in.start_date = opening.as_of.clone();
            resumed_in.principal_cents = opening.principal_cents;
            resumed_in.term_months = opening.payments_left;
            resumed_in.deposits = Vec::new();
            resumed_in.first_due_date = None;
            let resumed = evaluate_servicing_loan(&resumed_in).unwrap();
            assert_eq!(
                resumed.summary.unpaid_fees_cents, uninterrupted.summary.unpaid_fees_cents,
                "{model:?} cut={cut} fees"
            );
            assert_eq!(
                resumed.summary.payoff_quote_cents, uninterrupted.summary.payoff_quote_cents,
                "{model:?} cut={cut} payoff"
            );
            assert_eq!(
                resumed.summary.total_past_due_cents, uninterrupted.summary.total_past_due_cents,
                "{model:?} cut={cut} past_due"
            );
            assert_eq!(
                resumed.highlights.days_past_due, uninterrupted.highlights.days_past_due,
                "{model:?} cut={cut} dpd"
            );
            assert_eq!(
                certify_servicing_loan(&resumed_in).unwrap().status,
                "CERTIFIED",
                "{model:?} cut={cut} cert"
            );
        }
        // Specific DSI #249 expectation: $30 fees, $112.96 payoff, $82.96 past due.
        if model == BillingModel::DailySimpleInterest {
            assert_eq!(uninterrupted.summary.unpaid_fees_cents, 3_000);
            assert_eq!(uninterrupted.summary.payoff_quote_cents, 11_296);
            assert_eq!(uninterrupted.summary.total_past_due_cents, 8_296);
        }
    }
}

#[test]
fn issue_250_amortized_split_and_staggered_refunds_after_maturity() {
    let day = "2026-03-16";
    let make = |parts: Vec<(&str, i64)>, snap: &str| ServicingLoanInput {
        id: "A250".into(),
        name: "Synthetic".into(),
        start_date: "2024-01-01".into(),
        snapshot_date: snap.into(),
        annual_rate_pct: Some(15.0),
        principal_cents: 600_000,
        term_months: 24,
        billing_model: BillingModel::Amortized,
        convention: DayCountConvention::Actual365,
        allocation_strategy: AllocationStrategy::Fifo,
        rounding_mode: RoundingMode::RoundHalfUp,
        deposits: vec![ServicingDeposit {
            id: "P".into(),
            effective_date: "2026-02-15".into(),
            amount_cents: 950_000,
            refunds: parts
                .into_iter()
                .enumerate()
                .map(|(i, (d, amt))| ServicingRefund {
                    id: format!("R{i}"),
                    effective_date: d.into(),
                    amount_cents: amt,
                    ..Default::default()
                })
                .collect(),
            ..Default::default()
        }],
        ..Default::default()
    };

    let single = evaluate_servicing_loan(&make(vec![(day, 340_655)], day)).unwrap();
    let split_mid = evaluate_servicing_loan(&make(vec![(day, 290_655), (day, 50_000)], day)).unwrap();
    let split_big = evaluate_servicing_loan(&make(vec![(day, 240_655), (day, 100_000)], day)).unwrap();

    for (label, rep, inp) in [
        ("single", &single, make(vec![(day, 340_655)], day)),
        ("split_mid", &split_mid, make(vec![(day, 290_655), (day, 50_000)], day)),
        ("split_big", &split_big, make(vec![(day, 240_655), (day, 100_000)], day)),
    ] {
        let open_due: i64 = rep.bills.iter().map(|b| b.remaining_due_cents).sum();
        assert_eq!(rep.summary.payoff_quote_cents, 100_000, "{label} payoff");
        assert_eq!(open_due, 100_000, "{label} open_due");
        assert_eq!(certify_servicing_loan(&inp).unwrap().status, "CERTIFIED", "{label} cert");

        // Paying listed open bills closes cleanly to $0.00.
        let mut close_in = inp;
        close_in.deposits.push(ServicingDeposit {
            id: "CLOSE".into(),
            effective_date: day.into(),
            amount_cents: open_due,
            ..Default::default()
        });
        assert_eq!(
            evaluate_servicing_loan(&close_in).unwrap().summary.payoff_quote_cents,
            0,
            "{label} close"
        );
    }

    // By May 16, split matches single on past due and payoff.
    let single_may = evaluate_servicing_loan(&make(vec![(day, 340_655)], "2026-05-16")).unwrap();
    let split_may = evaluate_servicing_loan(&make(vec![(day, 290_655), (day, 50_000)], "2026-05-16")).unwrap();
    assert_eq!(split_may.summary.payoff_quote_cents, single_may.summary.payoff_quote_cents);
    assert_eq!(split_may.summary.total_past_due_cents, single_may.summary.total_past_due_cents);

    // Staggered post-maturity refunds also keep full principal on bills and certify cleanly.
    let stag_in = make(vec![("2026-03-16", 290_655), ("2026-04-16", 50_000)], "2026-05-16");
    let stag = evaluate_servicing_loan(&stag_in).unwrap();
    let stag_open: i64 = stag.bills.iter().map(|b| b.remaining_due_cents).sum();
    assert!(stag_open >= stag.summary.remaining_principal_cents);
    assert_eq!(certify_servicing_loan(&stag_in).unwrap().status, "CERTIFIED");
}

#[test]
fn issue_251_include_filter_never_changes_verify_or_certify() {
    let day = "2026-02-01";
    let good = ServicingPostedPayment {
        deposit_id: "p".into(),
        interest_cents: Some(1_000),
        principal_cents: Some(7_885),
        fees_cents: Some(0),
        balance_cents: Some(92_115),
        ..Default::default()
    };
    let bad_bal = ServicingPostedPayment {
        balance_cents: Some(92_116),
        ..good.clone()
    };

    for inc in [
        None,
        Some(vec![ServicingReportSection::Summary]),
        Some(vec![ServicingReportSection::Bills]),
        Some(vec![
            ServicingReportSection::Summary,
            ServicingReportSection::DepositTraces,
        ]),
        Some(vec![
            ServicingReportSection::Bills,
            ServicingReportSection::DepositTraces,
        ]),
    ] {
        let loan = ServicingLoanInput {
            id: "A251".into(),
            name: "A251".into(),
            start_date: "2026-01-01".into(),
            snapshot_date: day.into(),
            principal_cents: 100_000,
            annual_rate_bps: 1_200,
            term_months: 12,
            billing_model: BillingModel::Amortized,
            allocation_strategy: AllocationStrategy::Fifo,
            convention: DayCountConvention::Thirty360,
            rounding_mode: RoundingMode::RoundHalfEven,
            deposits: vec![ServicingDeposit {
                id: "p".into(),
                amount_cents: 8_885,
                effective_date: day.into(),
                ..Default::default()
            }],
            include: inc.clone(),
            ..Default::default()
        };

        // Missing posting must always error (never falsely match).
        let r_miss = verify_portfolio_values(
            &[serde_json::to_value(ServicingVerifyCase {
                servicing_loan: loan.clone(),
                posted: vec![],
                tolerance_cents: None,
                seed: None,
            })
            .unwrap()],
            day,
        )
        .unwrap();
        assert_eq!(r_miss.matched, 0, "inc={inc:?} missing");
        assert_eq!(r_miss.errors.len(), 1, "inc={inc:?} missing err");

        // Correct posting must always match.
        let r_ok = verify_portfolio_values(
            &[serde_json::to_value(ServicingVerifyCase {
                servicing_loan: loan.clone(),
                posted: vec![good.clone()],
                tolerance_cents: None,
                seed: None,
            })
            .unwrap()],
            day,
        )
        .unwrap();
        assert_eq!(r_ok.matched, 1, "inc={inc:?} good");
        assert_eq!(r_ok.errors.len(), 0, "inc={inc:?} good err");

        // Off-by-1c balance must always flag.
        let r_bad = verify_portfolio_values(
            &[serde_json::to_value(ServicingVerifyCase {
                servicing_loan: loan.clone(),
                posted: vec![bad_bal.clone()],
                tolerance_cents: None,
                seed: None,
            })
            .unwrap()],
            day,
        )
        .unwrap();
        assert_eq!(r_bad.flagged, 1, "inc={inc:?} bad_bal");

        // certify_servicing_loan always evaluates full report internally.
        assert_eq!(certify_servicing_loan(&loan).unwrap().status, "CERTIFIED", "inc={inc:?} cert");

        // External verify_servicing_report_invariants must reject a report evaluated with omitted sections.
        if inc.is_some() {
            let partial = evaluate_servicing_loan(&loan).unwrap();
            assert_eq!(
                verify_servicing_report_invariants(&loan, &partial).unwrap().status,
                "INVARIANT_FAILED",
                "inc={inc:?} partial report"
            );
        }
    }
}

#[test]
fn issue_252_dsi_three_view_conservation_principal_only_and_slice_continuity() {
    // 1. Partial payment ($50 at 0%) on due date, 1 day early, and 1 day late.
    for pay_date in ["2026-01-31", "2026-02-01", "2026-02-02"] {
        let r = evaluate_dsi_three_view(&DsiReamortInput {
            start_date: "2026-01-01".into(),
            as_of_date: pay_date.into(),
            principal_cents: 120_000,
            annual_rate_bps: 0,
            annual_rate_pct: None,
            term_months: 12,
            convention: DayCountConvention::Thirty360,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: Vec::new(),
            payments: vec![DsiReceipt {
                id: "p".into(),
                date: pay_date.into(),
                amount_cents: 5_000,
                principal_only: false,
            }],
        })
        .unwrap();
        let re_prin: i64 = r.rows.iter().map(|row| row.re_amortized_principal_cents).sum();
        assert_eq!(re_prin, 120_000, "pay_date={pay_date} re_prin");
        assert_eq!(r.rows[0].re_amortized_end_balance_cents, 115_000, "pay_date={pay_date}");
    }

    // 2. Principal-only payment matches replay_dsi_loan (carries $12 unpaid interest).
    let po_rep = evaluate_dsi_three_view(&DsiReamortInput {
        start_date: "2026-01-01".into(),
        as_of_date: "2026-02-01".into(),
        principal_cents: 120_000,
        annual_rate_bps: 1_200,
        annual_rate_pct: None,
        term_months: 12,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfEven,
        rate_changes: Vec::new(),
        payments: vec![DsiReceipt {
            id: "p".into(),
            date: "2026-02-01".into(),
            amount_cents: 20_000,
            principal_only: true,
        }],
    })
    .unwrap();
    let replay = replay_dsi_loan(&DsiInput {
        start_date: "2026-01-01".into(),
        as_of: Some("2026-02-01".into()),
        principal_cents: 120_000,
        annual_rate_bps: 1_200,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfEven,
        payments: vec![DsiReceipt {
            id: "p".into(),
            date: "2026-02-01".into(),
            amount_cents: 20_000,
            principal_only: true,
        }],
        ..Default::default()
    })
    .unwrap();
    let po_prin_sum: i64 = po_rep
        .rows
        .iter()
        .map(|r| r.actual_principal_cents.unwrap_or(0))
        .sum();
    let po_int_sum: i64 = po_rep
        .rows
        .iter()
        .map(|r| r.actual_interest_cents.unwrap_or(0))
        .sum();
    assert_eq!(po_prin_sum, 20_000);
    assert_eq!(po_int_sum, 0);
    assert_eq!(po_rep.ending_unpaid_interest_cents, replay.ending_unpaid_interest_cents);
    assert_eq!(po_rep.ending_unpaid_interest_cents, 1_200);

    // 3. Multi-bill receipt slice opening balance continuity.
    let multi = evaluate_dsi_three_view(&DsiReamortInput {
        start_date: "2026-01-01".into(),
        as_of_date: "2026-02-01".into(),
        principal_cents: 120_000,
        annual_rate_bps: 0,
        annual_rate_pct: None,
        term_months: 12,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfEven,
        rate_changes: Vec::new(),
        payments: vec![DsiReceipt {
            id: "p".into(),
            date: "2026-02-01".into(),
            amount_cents: 20_000,
            principal_only: false,
        }],
    })
    .unwrap();
    assert_eq!(multi.rows[0].re_amortized_end_balance_cents, 110_000);
    assert_eq!(multi.rows[1].re_amortized_start_balance_cents, 110_000);
    assert_eq!(multi.rows[1].re_amortized_end_balance_cents, 100_000);
}

#[test]
fn issue_253_fee_ledger_cumulative_on_time_payments_block_late_fee() {
    let run = |parts: Vec<(&str, i64)>, fee_date: &str| {
        let mut events: Vec<FeeLedgerEvent> = parts
            .into_iter()
            .enumerate()
            .map(|(i, (d, amt))| FeeLedgerEvent::Payment {
                id: format!("P{i}"),
                period: 1,
                sequence: i + 1,
                effective_date: d.into(),
                channel: None,
                amount_cents: amt,
            })
            .collect();
        let next_seq = events.len() + 1;
        events.push(FeeLedgerEvent::FeeAssess {
            id: "F1".into(),
            period: 1,
            sequence: next_seq,
            effective_date: fee_date.into(),
            channel: None,
            reason: None,
            fee_code: "LATE".into(),
            amount_cents: 1_500,
        });
        replay_fee_ledger(&FeeLedgerInput {
            version: "fee-ledger.v1".into(),
            loan_id: "SYN".into(),
            as_of: fee_date.into(),
            contract: FeeLedgerContract {
                start_date: "2026-01-01".into(),
                principal_cents: 120_000,
                annual_rate_bps: 0,
                annual_rate_pct: None,
                term_months: 12,
                waterfall: "INTEREST_FEES_PRINCIPAL".into(),
                fee_rules: vec![FeeRuleDefinition {
                    code: "LATE".into(),
                    label: "Late fee".into(),
                    category: "LATE".into(),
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
                }],
            },
            events,
        })
    };

    // Single $100, split $60+$40, reversed $40+$60, 3 receipts, separate dates within grace: all blocked!
    for parts in [
        vec![("2026-02-01", 10_000)],
        vec![("2026-02-01", 6_000), ("2026-02-01", 4_000)],
        vec![("2026-02-01", 4_000), ("2026-02-01", 6_000)],
        vec![("2026-02-01", 3_000), ("2026-02-01", 3_000), ("2026-02-01", 4_000)],
        vec![("2026-02-01", 5_000), ("2026-02-06", 5_000)],
    ] {
        let v = run(parts.clone(), "2026-02-07");
        assert_eq!(v["status"], "RULE_VIOLATION", "{parts:?}: {v}");
        assert_eq!(v["code"], "GRACE_PERIOD_ACTIVE", "{parts:?}: {v}");
    }

    // 1¢ short ($99.99) or paid after grace cutoff ($50 Feb 1 + $50 Feb 7): fee permitted!
    assert_eq!(run(vec![("2026-02-01", 9_999)], "2026-02-07")["status"], "CALCULATED");
    assert_eq!(
        run(vec![("2026-02-01", 5_000), ("2026-02-07", 5_000)], "2026-02-07")["status"],
        "CALCULATED"
    );
}

#[test]
fn issue_254_explain_loan_differences_matches_verify_loan() {
    let day = "2026-02-01";
    let loan = Loan {
        id: "A254".into(),
        start_date: "2026-01-01".into(),
        loan_amount: 1_000.0,
        annual_interest_rate: 0.12,
        annual_rate_pct: None,
        term: 12,
        billing_model: Some(BillingModel::DailySimpleInterest),
        convention: Some(DayCountConvention::Actual365),
        rounding_mode: None,
        interest_rounding_rule: None,
        due_day: None,
        first_due_date: None,
        due_dates: Vec::new(),
        due_date_overrides: Vec::new(),
        regular_payments_count_from: None,
        contract_payment_cents: None,
        early_payment_window_days: None,
        tolerance_cents: None,
        rate_changes: Vec::new(),
        fees: Vec::new(),
        payments: vec![LoanPayment {
            id: "p".into(),
            date: day.into(),
            amount: 100.0,
            principal_only: true,
        }],
    };

    let bad_case = LoanCase {
        loan: loan.clone(),
        reported: HashMap::from([(
            "p".into(),
            Posting {
                interest: 10.19,
                principal: 89.81,
                fees: 0.0,
                balance: 910.19,
            },
        )]),
        seed: None,
    };
    let good_case = LoanCase {
        loan,
        reported: HashMap::from([(
            "p".into(),
            Posting {
                interest: 0.0,
                principal: 100.0,
                fees: 0.0,
                balance: 900.0,
            },
        )]),
        seed: None,
    };

    let v_bad = verify_loan(&bad_case, day).unwrap();
    let e_bad = explain_loan_differences(&bad_case, day).unwrap();
    assert_eq!((v_bad.ending_balance_delta * 100.0).round() as i64, 1_019);
    assert_eq!(e_bad.ending_balance_delta_cents, 1_019);
    assert_eq!(e_bad.differences.len(), 1);
    assert_eq!(e_bad.primary_cause.as_deref(), Some("PRINCIPAL_ONLY_IGNORED"));

    let v_good = verify_loan(&good_case, day).unwrap();
    let e_good = explain_loan_differences(&good_case, day).unwrap();
    assert_eq!((v_good.ending_balance_delta * 100.0).round() as i64, 0);
    assert_eq!(e_good.ending_balance_delta_cents, 0);
    assert!(e_good.differences.is_empty());
}

#[test]
fn issue_255_verify_portfolio_rejects_conflicting_cent_and_dollar_aliases() {
    let day = "2026-02-01";
    let base_loan = |id: &str| ServicingLoanInput {
        id: id.into(),
        name: id.into(),
        start_date: "2026-01-01".into(),
        snapshot_date: day.into(),
        principal_cents: 100_000,
        annual_rate_bps: 1_200,
        term_months: 12,
        billing_model: BillingModel::Amortized,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfEven,
        deposits: vec![ServicingDeposit {
            id: "p".into(),
            amount_cents: 8_885,
            effective_date: day.into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let good = ServicingPostedPayment {
        deposit_id: "p".into(),
        fees_cents: Some(0),
        fees: Some(0.0),
        interest_cents: Some(1_000),
        interest: Some(10.0),
        principal_cents: Some(7_885),
        principal: Some(78.85),
        balance_cents: Some(92_115),
        balance: Some(921.15),
    };
    let conflicts = [
        ServicingPostedPayment {
            interest: Some(100.0),
            ..good.clone()
        },
        ServicingPostedPayment {
            fees: Some(5.0),
            ..good.clone()
        },
        ServicingPostedPayment {
            principal: Some(70.0),
            ..good.clone()
        },
        ServicingPostedPayment {
            balance: Some(922.15),
            ..good.clone()
        },
    ];

    for (i, bad) in conflicts.into_iter().enumerate() {
        let rep = verify_portfolio_values(
            &[
                serde_json::to_value(ServicingVerifyCase {
                    servicing_loan: base_loan(&format!("BAD{i}")),
                    posted: vec![bad],
                    tolerance_cents: Some(10_000), // tolerance must not hide input conflict!
                    seed: None,
                })
                .unwrap(),
                serde_json::to_value(ServicingVerifyCase {
                    servicing_loan: base_loan("GOOD"),
                    posted: vec![good.clone()],
                    tolerance_cents: None,
                    seed: None,
                })
                .unwrap(),
            ],
            day,
        )
        .unwrap();
        assert_eq!(rep.matched, 1, "case {i} good loan must still evaluate");
        assert_eq!(rep.errors.len(), 1, "case {i} conflict must error");
        assert!(rep.errors[0].error.contains("conflicting"), "{}", rep.errors[0].error);
        assert!(rep.errors[0].error.contains(&format!("BAD{i}")), "{}", rep.errors[0].error);
    }
}

#[test]
fn issue_256_verify_report_rejects_identity_date_and_closing_snapshot_tampering() {
    let day = "2026-02-01";
    let input = ServicingLoanInput {
        id: "A".into(),
        name: "A".into(),
        start_date: "2026-01-01".into(),
        snapshot_date: day.into(),
        principal_cents: 100_000,
        annual_rate_bps: 1_200,
        term_months: 12,
        billing_model: BillingModel::Amortized,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfEven,
        deposits: vec![ServicingDeposit {
            id: "p".into(),
            effective_date: day.into(),
            amount_cents: 8_885,
            ..Default::default()
        }],
        ..Default::default()
    };
    let original = evaluate_servicing_loan(&input).unwrap();
    assert_eq!(
        verify_servicing_report_invariants(&input, &original).unwrap().status,
        "CERTIFIED"
    );

    let mut wrong_id = original.clone();
    wrong_id.loan_id = "B".into();
    assert_eq!(
        verify_servicing_report_invariants(&input, &wrong_id).unwrap().status,
        "INVARIANT_FAILED"
    );

    let mut wrong_date = original.clone();
    wrong_date.snapshot_date = "2030-01-01".into();
    assert_eq!(
        verify_servicing_report_invariants(&input, &wrong_date).unwrap().status,
        "INVARIANT_FAILED"
    );

    let mut wrong_cs = original;
    wrong_cs.closing_snapshot.principal_cents += 50_000;
    assert_eq!(
        verify_servicing_report_invariants(&input, &wrong_cs).unwrap().status,
        "INVARIANT_FAILED"
    );
}

#[test]
fn issue_257_zero_term_post_maturity_handoff_round_trips_all_models() {
    for (model, refund_amt) in [
        (BillingModel::Amortized, 340_655i64),
        (BillingModel::DailySimpleInterest, 258_658i64),
        (BillingModel::MonthlyOnBalance, 258_658i64),
    ] {
        let base = ServicingLoanInput {
            id: "A257".into(),
            name: "Synthetic".into(),
            start_date: "2024-01-01".into(),
            snapshot_date: "2026-03-16".into(),
            annual_rate_pct: Some(15.0),
            principal_cents: 600_000,
            term_months: 24,
            billing_model: model,
            convention: DayCountConvention::Actual365,
            allocation_strategy: AllocationStrategy::Fifo,
            rounding_mode: RoundingMode::RoundHalfUp,
            deposits: vec![ServicingDeposit {
                id: "P".into(),
                effective_date: "2026-02-15".into(),
                amount_cents: 950_000,
                refunds: vec![ServicingRefund {
                    id: "R0".into(),
                    effective_date: "2026-03-16".into(),
                    amount_cents: refund_amt,
                    ..Default::default()
                }],
                ..Default::default()
            }],
            ..Default::default()
        };
        let s = evaluate_servicing_loan(&base).unwrap().closing_snapshot;
        assert_eq!(s.payments_left, 0, "{model:?}");

        let mut next = base.clone();
        next.opening = Some(s.clone());
        next.start_date = "2026-03-16".into();
        next.principal_cents = s.principal_cents;
        next.term_months = s.payments_left; // 0!
        next.contract_payment_cents = s.regular_payment_cents;
        next.deposits = Vec::new();
        next.snapshot_date = "2026-05-16".into();

        let mut straight = base;
        straight.snapshot_date = "2026-05-16".into();

        let r_next = evaluate_servicing_loan(&next).unwrap();
        let r_straight = evaluate_servicing_loan(&straight).unwrap();
        assert_eq!(r_next.summary.payoff_quote_cents, r_straight.summary.payoff_quote_cents, "{model:?}");
        assert_eq!(r_next.highlights.days_past_due, r_straight.highlights.days_past_due, "{model:?}");
        assert_eq!(certify_servicing_loan(&next).unwrap().status, "CERTIFIED", "{model:?}");
    }

    // Fresh origination with term_months == 0 must still fail closed.
    let fresh_zero = ServicingLoanInput {
        id: "BAD".into(),
        name: "BAD".into(),
        start_date: "2026-01-01".into(),
        snapshot_date: "2026-02-01".into(),
        principal_cents: 100_000,
        term_months: 0,
        ..Default::default()
    };
    assert!(evaluate_servicing_loan(&fresh_zero).is_err());
}
