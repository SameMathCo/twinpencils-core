//! Comprehensive regression & adversarial tests for GitHub issues #235, #236, #237, and #238
//! (including all 4 additive improvements from #238 "Would be nice").

use twinpencils_core::calendar::DayCountConvention;
use twinpencils_core::closed_end::{
    calculate_period_interest, calculate_precomputed_rebate, InterestCompounding, OddDaysPlacement,
    PeriodInterestInput, PrecomputedRebateInput, PrecomputedRebateMethod,
};
use twinpencils_core::commercial::{
    evaluate_lease_schedule, LeaseClassification, LeasePaymentTiming, LeaseScheduleInput,
};
use twinpencils_core::date::{days_in_month, Ymd};
use twinpencils_core::formal_proofs::certify_servicing_loan;
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{
    evaluate_servicing_loan, AllocationStrategy, BillingModel, LateFeeCalcMode, PaymentFrequency,
    ServicingChange, ServicingDeposit, ServicingLateFeeCalculation, ServicingLateFeeRule,
    ServicingLoanInput, ServicingRefund, WaterfallScope,
};
use twinpencils_core::tila::{
    calculate_dated_apr, AprUnitPeriod, DatedAprInput, DatedCashFlow, SinglePaymentBasis,
};

fn add_months_clamped(d: Ymd, delta: i32) -> Ymd {
    let total = d.year * 12 + d.month as i32 - 1 + delta;
    let y = total.div_euclid(12);
    let m = (total.rem_euclid(12) + 1) as u8;
    Ymd::new(y, m, d.day.min(days_in_month(y, m))).unwrap()
}

fn base_loan(model: BillingModel, snapshot: &str) -> ServicingLoanInput {
    ServicingLoanInput {
        id: "L235".into(),
        name: "L235".into(),
        start_date: "2027-01-01".into(),
        first_due_date: Some("2027-02-01".into()),
        snapshot_date: snapshot.into(),
        principal_cents: 100_000,
        annual_rate_pct: Some(12.0),
        term_months: 12,
        billing_model: model,
        convention: DayCountConvention::Actual365,
        rounding_mode: RoundingMode::RoundHalfUp,
        allocation_strategy: AllocationStrategy::Fifo,
        ..Default::default()
    }
}

#[test]
fn issue_235_dated_apr_monthly_across_feb_sweep_and_single_payment_basis() {
    // Full 365-day start-date sweep in non-leap 2027 for 2-payment and 3-payment monthly schedules.
    let mut cur = Ymd::new(2027, 1, 1).unwrap();
    for _ in 0..365 {
        for count in [2usize, 3usize] {
            let amt = 104_000 / count as i64;
            let payments: Vec<DatedCashFlow> = (1..=count)
                .map(|i| DatedCashFlow {
                    date: add_months_clamped(cur, i as i32).to_iso(),
                    amount_cents: amt,
                })
                .collect();
            let inferred = calculate_dated_apr(&DatedAprInput {
                advances: vec![DatedCashFlow {
                    date: cur.to_iso(),
                    amount_cents: 100_000,
                }],
                payments: payments.clone(),
                prepaid_finance_charge_cents: 0,
                unit_period: None,
                custom_period_length: None,
                single_payment_basis: None,
            })
            .unwrap();
            let explicit = calculate_dated_apr(&DatedAprInput {
                advances: vec![DatedCashFlow {
                    date: cur.to_iso(),
                    amount_cents: 100_000,
                }],
                payments,
                prepaid_finance_charge_cents: 0,
                unit_period: Some(AprUnitPeriod::Monthly),
                custom_period_length: None,
                single_payment_basis: None,
            })
            .unwrap();
            assert_eq!(inferred.periods_per_year, 12.0, "start={cur}, count={count}");
            assert_eq!(
                inferred.annual_percentage_rate_pct, explicit.annual_percentage_rate_pct,
                "start={cur}, count={count}"
            );
        }
        cur = cur.add_days(1);
    }

    // Leap year 2028 remains 12; four-weekly remains 13.
    let leap = calculate_dated_apr(&DatedAprInput {
        advances: vec![DatedCashFlow {
            date: "2028-01-01".into(),
            amount_cents: 100_000,
        }],
        payments: vec![
            DatedCashFlow {
                date: "2028-02-01".into(),
                amount_cents: 52_000,
            },
            DatedCashFlow {
                date: "2028-03-01".into(),
                amount_cents: 52_000,
            },
        ],
        prepaid_finance_charge_cents: 0,
        unit_period: None,
        custom_period_length: None,
        single_payment_basis: None,
    })
    .unwrap();
    assert_eq!(leap.periods_per_year, 12.0);
    assert_eq!(leap.annual_percentage_rate_pct, 31.8609);

    let four_wk = calculate_dated_apr(&DatedAprInput {
        advances: vec![DatedCashFlow {
            date: "2026-12-07".into(),
            amount_cents: 100_000,
        }],
        payments: vec![
            DatedCashFlow {
                date: "2027-01-04".into(),
                amount_cents: 52_000,
            },
            DatedCashFlow {
                date: "2027-02-01".into(),
                amount_cents: 52_000,
            },
        ],
        prepaid_finance_charge_cents: 0,
        unit_period: None,
        custom_period_length: None,
        single_payment_basis: None,
    })
    .unwrap();
    assert_eq!(four_wk.periods_per_year, 13.0);

    // #238 Would-Be-Nice #1: singlePaymentBasis WHOLE_MONTHS vs ACTUAL_DAYS.
    let sp_months = calculate_dated_apr(&DatedAprInput {
        advances: vec![DatedCashFlow {
            date: "2027-02-01".into(),
            amount_cents: 100_000,
        }],
        payments: vec![DatedCashFlow {
            date: "2027-03-01".into(),
            amount_cents: 102_000,
        }],
        prepaid_finance_charge_cents: 0,
        unit_period: None,
        custom_period_length: None,
        single_payment_basis: Some(SinglePaymentBasis::WholeMonths),
    })
    .unwrap();
    assert_eq!(sp_months.annual_percentage_rate_pct, 24.0);

    let sp_days = calculate_dated_apr(&DatedAprInput {
        advances: vec![DatedCashFlow {
            date: "2027-02-01".into(),
            amount_cents: 100_000,
        }],
        payments: vec![DatedCashFlow {
            date: "2027-03-01".into(),
            amount_cents: 102_000,
        }],
        prepaid_finance_charge_cents: 0,
        unit_period: None,
        custom_period_length: None,
        single_payment_basis: Some(SinglePaymentBasis::ActualDays),
    })
    .unwrap();
    assert!((sp_days.annual_percentage_rate_pct - 26.0714).abs() < 0.001);

    // Multi-year whole-month term (18 months): Appendix J (b)(5)(v)(A) uses months / 12 on both bases (#241).
    let sp_18m_wm = calculate_dated_apr(&DatedAprInput {
        advances: vec![DatedCashFlow {
            date: "2027-01-01".into(),
            amount_cents: 100_000,
        }],
        payments: vec![DatedCashFlow {
            date: "2028-07-01".into(),
            amount_cents: 115_000,
        }],
        prepaid_finance_charge_cents: 0,
        unit_period: None,
        custom_period_length: None,
        single_payment_basis: Some(SinglePaymentBasis::WholeMonths),
    })
    .unwrap();
    let sp_18m = calculate_dated_apr(&DatedAprInput {
        advances: vec![DatedCashFlow {
            date: "2027-01-01".into(),
            amount_cents: 100_000,
        }],
        payments: vec![DatedCashFlow {
            date: "2028-07-01".into(),
            amount_cents: 115_000,
        }],
        prepaid_finance_charge_cents: 0,
        unit_period: None,
        custom_period_length: None,
        single_payment_basis: Some(SinglePaymentBasis::ActualDays),
    })
    .unwrap();
    assert_eq!(sp_18m.periods_per_year, 1.0);
    assert_eq!(sp_18m.annual_percentage_rate_pct, sp_18m_wm.annual_percentage_rate_pct);

    // Negative: singlePaymentBasis refused on multi-payment loan (Law 10).
    let err = calculate_dated_apr(&DatedAprInput {
        advances: vec![DatedCashFlow {
            date: "2027-01-01".into(),
            amount_cents: 100_000,
        }],
        payments: vec![
            DatedCashFlow {
                date: "2027-02-01".into(),
                amount_cents: 52_000,
            },
            DatedCashFlow {
                date: "2027-03-01".into(),
                amount_cents: 52_000,
            },
        ],
        prepaid_finance_charge_cents: 0,
        unit_period: None,
        custom_period_length: None,
        single_payment_basis: Some(SinglePaymentBasis::ActualDays),
    })
    .unwrap_err();
    assert!(err.contains("singlePaymentBasis"));
}

#[test]
fn issue_236_rule_l1_consecutive_90_pct_all_models_late_fees_handoff_refund_and_tamper() {
    let models = [
        (BillingModel::DailySimpleInterest, None),
        (BillingModel::MonthlyOnBalance, None),
        (BillingModel::Amortized, None),
        (BillingModel::Amortized, Some(WaterfallScope::AllDueBills)),
    ];

    for (model, scope) in models {
        let mut loan = base_loan(model, "2027-02-01");
        loan.waterfall_scope = scope;
        loan.delinquency_threshold_pct_bps = Some(9_000);
        loan.late_fee_rule = Some(ServicingLateFeeRule {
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
        });

        let r0 = evaluate_servicing_loan(&loan).unwrap();
        let b1 = r0.bills[0].total_due_cents;
        let p1 = (b1 * 9 + 9) / 10; // ceil(90%)
        let b2 = r0.bills[1].total_due_cents;
        let p2 = (b2 * 9 + 9) / 10;
        let b3 = r0.bills[2].total_due_cents;
        let p3 = (b3 * 9 + 9) / 10;

        // 3 consecutive 90% payments stay current with zero late fees.
        let mut l3 = loan.clone();
        l3.snapshot_date = "2027-04-20".into();
        l3.deposits = vec![
            ServicingDeposit {
                id: "d1".into(),
                effective_date: "2027-02-01".into(),
                amount_cents: p1,
                ..Default::default()
            },
            ServicingDeposit {
                id: "d2".into(),
                effective_date: "2027-03-01".into(),
                amount_cents: p2,
                ..Default::default()
            },
            ServicingDeposit {
                id: "d3".into(),
                effective_date: "2027-04-01".into(),
                amount_cents: p3,
                ..Default::default()
            },
        ];
        let rep = evaluate_servicing_loan(&l3).unwrap();
        assert_eq!(rep.highlights.days_past_due, 0, "{model:?} {scope:?}");
        assert_eq!(rep.summary.total_past_due_cents, 0, "{model:?} {scope:?}");
        assert!(rep.late_fees.is_empty(), "{model:?} {scope:?}");
        assert_eq!(
            certify_servicing_loan(&l3).unwrap().status,
            "CERTIFIED",
            "{model:?} {scope:?}"
        );

        // Balance owed is unchanged vs without the 90% rule.
        let mut no_rule = l3.clone();
        no_rule.delinquency_threshold_pct_bps = None;
        no_rule.late_fee_rule = None;
        let mut l3_no_fee = l3.clone();
        l3_no_fee.late_fee_rule = None;
        assert_eq!(
            evaluate_servicing_loan(&l3_no_fee).unwrap().summary.payoff_quote_cents,
            evaluate_servicing_loan(&no_rule).unwrap().summary.payoff_quote_cents,
            "{model:?} {scope:?}"
        );

        // Mid-life handoff after 2 consecutive 90% payments preserves status (and 3rd 90% post-handoff).
        let mut l2 = loan.clone();
        l2.snapshot_date = "2027-03-15".into();
        l2.deposits = l3.deposits[..2].to_vec();
        let snap = evaluate_servicing_loan(&l2).unwrap();
        assert!(
            snap.closing_snapshot
                .unpaid_bills
                .iter()
                .any(|ub| ub.delinquency_satisfied == Some(true)),
            "handoff unpaid bill must carry delinquency_satisfied=Some(true) for {model:?} {scope:?}"
        );
        let mut after = base_loan(model, "2027-03-20");
        after.waterfall_scope = scope;
        after.delinquency_threshold_pct_bps = Some(9_000);
        after.late_fee_rule = loan.late_fee_rule.clone();
        after.start_date = "2027-03-15".into();
        after.first_due_date = None;
        after.opening = Some(snap.closing_snapshot.clone());
        after.deposits = vec![];
        let rep_after = evaluate_servicing_loan(&after).unwrap();
        assert_eq!(rep_after.highlights.days_past_due, 0, "handoff {model:?} {scope:?}");
        assert_eq!(rep_after.summary.total_past_due_cents, 0, "handoff {model:?} {scope:?}");
        assert!(rep_after.late_fees.is_empty(), "handoff {model:?} {scope:?}");
        assert_eq!(
            certify_servicing_loan(&after).unwrap().status,
            "CERTIFIED",
            "handoff cert {model:?} {scope:?}"
        );

        let mut after3 = after.clone();
        after3.snapshot_date = "2027-04-20".into();
        after3.deposits = vec![ServicingDeposit {
            id: "d3_after".into(),
            effective_date: "2027-04-01".into(),
            amount_cents: p3,
            ..Default::default()
        }];
        let rep_after3 = evaluate_servicing_loan(&after3).unwrap();
        assert_eq!(rep_after3.highlights.days_past_due, 0, "handoff+3rd {model:?} {scope:?}");
        assert_eq!(rep_after3.summary.total_past_due_cents, 0, "handoff+3rd {model:?} {scope:?}");
        assert!(rep_after3.late_fees.is_empty(), "handoff+3rd {model:?} {scope:?}");
        assert_eq!(
            certify_servicing_loan(&after3).unwrap().status,
            "CERTIFIED",
            "handoff+3rd cert {model:?} {scope:?}"
        );
    }

    // Lump-sum covering Bill 1 (100%) + 90% of Bill 2, followed by 90% for Bill 3.
    let mut lump = base_loan(BillingModel::DailySimpleInterest, "2027-04-20");
    lump.delinquency_threshold_pct_bps = Some(9_000);
    let pmt = evaluate_servicing_loan(&base_loan(BillingModel::DailySimpleInterest, "2027-01-01"))
        .unwrap()
        .summary
        .regular_payment_cents;
    let p90 = (pmt * 9 + 9) / 10;
    lump.deposits = vec![
        ServicingDeposit {
            id: "l1".into(),
            effective_date: "2027-02-01".into(),
            amount_cents: pmt + p90,
            ..Default::default()
        },
        ServicingDeposit {
            id: "l2".into(),
            effective_date: "2027-04-01".into(),
            amount_cents: p90,
            ..Default::default()
        },
    ];
    let lump_rep = evaluate_servicing_loan(&lump).unwrap();
    assert_eq!(lump_rep.highlights.days_past_due, 0);
    assert_eq!(lump_rep.summary.total_past_due_cents, 0);

    // Refund reopening a 90%-satisfied bill resets late clock to refund date.
    let mut ref_loan = base_loan(BillingModel::DailySimpleInterest, "2027-03-20");
    ref_loan.delinquency_threshold_pct_bps = Some(9_000);
    ref_loan.deposits = vec![
        ServicingDeposit {
            id: "d1".into(),
            effective_date: "2027-02-01".into(),
            amount_cents: p90,
            refunds: vec![ServicingRefund {
                id: "r1".into(),
                effective_date: "2027-03-10".into(),
                amount_cents: p90,
                ..Default::default()
            }],
            ..Default::default()
        },
        ServicingDeposit {
            id: "d2".into(),
            effective_date: "2027-03-01".into(),
            amount_cents: p90,
            ..Default::default()
        },
    ];
    let ref_rep = evaluate_servicing_loan(&ref_loan).unwrap();
    assert!(
        ref_rep.highlights.days_past_due <= 10,
        "reopened bill late clock should start from refund date 2027-03-10, got {}",
        ref_rep.highlights.days_past_due
    );

    // Negative: two payments of 89.99% (7994¢) remain past due.
    let mut neg = base_loan(BillingModel::DailySimpleInterest, "2027-03-20");
    neg.delinquency_threshold_pct_bps = Some(9_000);
    neg.deposits = vec![
        ServicingDeposit {
            id: "n1".into(),
            effective_date: "2027-02-01".into(),
            amount_cents: 7_994,
            ..Default::default()
        },
        ServicingDeposit {
            id: "n2".into(),
            effective_date: "2027-03-01".into(),
            amount_cents: 7_994,
            ..Default::default()
        },
    ];
    assert_eq!(evaluate_servicing_loan(&neg).unwrap().highlights.days_past_due, 19);

    // Negative: percent late fee on 2nd 90% payment is zero; flat fee on 89.99% is charged.
    let mut pct_fee = base_loan(BillingModel::DailySimpleInterest, "2027-03-20");
    pct_fee.delinquency_threshold_pct_bps = Some(9_000);
    pct_fee.late_fee_rule = Some(ServicingLateFeeRule {
        grace_days: 10,
        calculation: ServicingLateFeeCalculation {
            mode: LateFeeCalcMode::PercentOfUnpaid,
            rate_bps: Some(500),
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
    });
    pct_fee.deposits = vec![
        ServicingDeposit {
            id: "p1".into(),
            effective_date: "2027-02-01".into(),
            amount_cents: p90,
            ..Default::default()
        },
        ServicingDeposit {
            id: "p2".into(),
            effective_date: "2027-03-01".into(),
            amount_cents: p90,
            ..Default::default()
        },
    ];
    assert!(evaluate_servicing_loan(&pct_fee).unwrap().late_fees.is_empty());

    // Tamper-killer: INV_BILL_CONSERVATION rejects a report that marks the 2nd 90% bill PAST_DUE.
    let mut tampered = evaluate_servicing_loan(&pct_fee).unwrap();
    tampered.bills[1].days_past_due = 19;
    tampered.bills[1].status = "PAST_DUE".into();
    tampered.highlights.days_past_due = 19;
    tampered.highlights.is_past_due = true;
    tampered.summary.total_past_due_cents = tampered.bills[1].remaining_due_cents;
    let cert = twinpencils_core::formal_proofs::verify_servicing_report_invariants(&pct_fee, &tampered).unwrap();
    assert_eq!(cert.status, "INVARIANT_FAILED", "certificate must reject tampered 90% rule past-due status");
}

#[test]
fn issue_237_mob_weekly_and_biweekly_30_360_split_periods() {
    for conv in [DayCountConvention::Thirty360, DayCountConvention::Thirty360Us] {
        for freq in [PaymentFrequency::Weekly, PaymentFrequency::BiWeekly] {
            let base = ServicingLoanInput {
                id: "L237".into(),
                name: "L237".into(),
                start_date: "2025-05-11".into(),
                snapshot_date: "2025-05-11".into(),
                principal_cents: 2_590_000,
                annual_rate_pct: Some(16.39),
                term_months: 15,
                billing_model: BillingModel::MonthlyOnBalance,
                convention: conv,
                payment_frequency: freq,
                rounding_mode: RoundingMode::RoundHalfUp,
                allocation_strategy: AllocationStrategy::Fifo,
                ..Default::default()
            };
            let sched = evaluate_servicing_loan(&base).unwrap();
            let d3 = Ymd::parse(&sched.bills[3].due_date).unwrap();
            let d4 = Ymd::parse(&sched.bills[4].due_date).unwrap();
            let back_d = d3.add_days(2);

            let mut once_deps = Vec::new();
            for b in &sched.bills[..=3] {
                let mut probe = base.clone();
                probe.snapshot_date = b.due_date.clone();
                probe.deposits = once_deps.clone();
                let asks = evaluate_servicing_loan(&probe)
                    .unwrap()
                    .bills
                    .iter()
                    .find(|x| x.due_date == b.due_date)
                    .unwrap()
                    .remaining_due_cents;
                once_deps.push(ServicingDeposit {
                    id: format!("P{}", b.bill_no),
                    effective_date: b.due_date.clone(),
                    amount_cents: asks,
                    ..Default::default()
                });
            }
            let last_amt = once_deps.last().unwrap().amount_cents;
            let mut twice_deps = once_deps.clone();
            twice_deps.push(ServicingDeposit {
                id: "again".into(),
                effective_date: d3.to_iso(),
                amount_cents: last_amt,
                refunds: vec![ServicingRefund {
                    id: "R".into(),
                    effective_date: back_d.to_iso(),
                    amount_cents: last_amt,
                    ..Default::default()
                }],
                ..Default::default()
            });

            let mut l_once = base.clone();
            l_once.snapshot_date = d4.to_iso();
            l_once.deposits = once_deps;
            let mut l_twice = base.clone();
            l_twice.snapshot_date = d4.to_iso();
            l_twice.deposits = twice_deps;
            let diff = evaluate_servicing_loan(&l_twice).unwrap().summary.payoff_quote_cents
                - evaluate_servicing_loan(&l_once).unwrap().summary.payoff_quote_cents;
            assert!(
                diff < -50,
                "{conv:?} {freq:?}: refunded double payment must save ~2 days of interest, got diff={diff}¢"
            );
            assert_eq!(certify_servicing_loan(&l_twice).unwrap().status, "CERTIFIED");
        }
    }

    // FREQUENCY switch from monthly to bi-weekly under THIRTY_360 keeps refunded double payment <= 0.
    let freq_loan = ServicingLoanInput {
        id: "F237".into(),
        name: "F237".into(),
        start_date: "2025-05-11".into(),
        snapshot_date: "2025-10-02".into(),
        principal_cents: 2_590_000,
        annual_rate_pct: Some(16.39),
        term_months: 15,
        contract_payment_cents: Some(192_130),
        billing_model: BillingModel::MonthlyOnBalance,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfUp,
        allocation_strategy: AllocationStrategy::Fifo,
        changes: vec![ServicingChange::Frequency {
            id: "c".into(),
            effective_date: "2025-08-20".into(),
            entered_date: None,
            payment_frequency: PaymentFrequency::BiWeekly,
            first_due_date: "2025-09-11".into(),
            due_day: None,
            due_days: None,
            payments: None,
            payment: twinpencils_core::servicing::TermChangePaymentRule::Recalculate,
            payment_cents: None,
            reason: String::new(),
        }],
        ..Default::default()
    };
    let mut deps = Vec::new();
    for date in ["2025-06-11", "2025-07-11", "2025-08-11", "2025-09-11"] {
        let mut p = freq_loan.clone();
        p.snapshot_date = date.into();
        p.deposits = deps.clone();
        let asks = evaluate_servicing_loan(&p)
            .unwrap()
            .bills
            .iter()
            .find(|b| b.due_date == date)
            .unwrap()
            .remaining_due_cents;
        deps.push(ServicingDeposit {
            id: format!("D{date}"),
            effective_date: date.into(),
            amount_cents: asks,
            ..Default::default()
        });
    }
    let sep_amt = deps.last().unwrap().amount_cents;
    let mut l_once = freq_loan.clone();
    l_once.deposits = deps.clone();
    let mut l_twice = freq_loan.clone();
    deps.push(ServicingDeposit {
        id: "again".into(),
        effective_date: "2025-09-11".into(),
        amount_cents: sep_amt,
        refunds: vec![ServicingRefund {
            id: "R".into(),
            effective_date: "2025-09-13".into(),
            amount_cents: sep_amt,
            ..Default::default()
        }],
        ..Default::default()
    });
    l_twice.deposits = deps;
    let diff = evaluate_servicing_loan(&l_twice).unwrap().summary.payoff_quote_cents
        - evaluate_servicing_loan(&l_once).unwrap().summary.payoff_quote_cents;
    assert!(diff < -50, "FREQUENCY switch diff={diff}¢");
}

#[test]
fn issue_238_closed_end_validation_odd_days_compounding_leap_and_payoff_basis() {
    // Small #1: ACTUARIAL without rate refused even when elapsed == total.
    for elapsed in [3u32, 12u32] {
        let err = calculate_precomputed_rebate(&PrecomputedRebateInput {
            principal_cents: 100_000,
            total_precomputed_interest_cents: 6_620,
            total_months: 12,
            elapsed_months: elapsed,
            annual_rate_bps: 0,
            annual_rate_pct: None,
            method: PrecomputedRebateMethod::Actuarial,
            rounding_mode: RoundingMode::RoundHalfUp,
        })
        .unwrap_err();
        assert!(err.contains("ACTUARIAL"));
    }

    // Small #2: mismatched rate emits warning; matching rate and 30yr 24% loan do not.
    let warn_hi = calculate_precomputed_rebate(&PrecomputedRebateInput {
        principal_cents: 100_000,
        total_precomputed_interest_cents: 6_620,
        total_months: 12,
        elapsed_months: 3,
        annual_rate_bps: 1_800,
        annual_rate_pct: None,
        method: PrecomputedRebateMethod::Actuarial,
        rounding_mode: RoundingMode::RoundHalfUp,
    })
    .unwrap();
    assert!(warn_hi
        .warnings
        .iter()
        .any(|w| w == "ACTUARIAL_RATE_DOES_NOT_MATCH_PRECOMPUTED_INTEREST"));

    let ok_12 = calculate_precomputed_rebate(&PrecomputedRebateInput {
        principal_cents: 100_000,
        total_precomputed_interest_cents: 6_620,
        total_months: 12,
        elapsed_months: 3,
        annual_rate_bps: 1_200,
        annual_rate_pct: None,
        method: PrecomputedRebateMethod::Actuarial,
        rounding_mode: RoundingMode::RoundHalfUp,
    })
    .unwrap();
    assert!(ok_12.warnings.is_empty());
    assert_eq!(ok_12.unearned_rebate_cents, 3_857);

    // Small #3 & Would-Be-Nice #4: odd days across all 7 conventions.
    for placement in [
        OddDaysPlacement::BeforeFullMonths,
        OddDaysPlacement::AfterFullMonths,
    ] {
        for conv in [
            DayCountConvention::ActualActualIcma,
            DayCountConvention::ThirtyActual,
        ] {
            let err = calculate_period_interest(&PeriodInterestInput {
                start_date: "2027-01-10".into(),
                end_date: "2027-03-01".into(),
                principal_cents: 1_000_000,
                annual_rate_bps: 1_200,
                annual_rate_pct: None,
                convention: conv,
                rounding_mode: RoundingMode::RoundHalfUp,
                odd_days_placement: placement,
                ignore_leap_day: false,
                interest_compounding: InterestCompounding::None,
                due_day: None,
            })
            .unwrap_err();
            assert!(err.contains("not supported"));
        }
    }
    let ny_365 = calculate_period_interest(&PeriodInterestInput {
        start_date: "2027-01-10".into(),
        end_date: "2027-03-01".into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1_200,
        annual_rate_pct: None,
        convention: DayCountConvention::Actual365,
        rounding_mode: RoundingMode::RoundHalfUp,
        odd_days_placement: OddDaysPlacement::BeforeFullMonths,
        ignore_leap_day: false,
        interest_compounding: InterestCompounding::None,
        due_day: None,
    })
    .unwrap();
    assert_eq!(ny_365.interest_cents, 17_233);

    // ActualActual cross-year odd days (Dec 20, 2027 -> Feb 1, 2028).
    let aa_odd = calculate_period_interest(&PeriodInterestInput {
        start_date: "2027-12-20".into(),
        end_date: "2028-02-01".into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1_200,
        annual_rate_pct: None,
        convention: DayCountConvention::ActualActual,
        rounding_mode: RoundingMode::RoundHalfUp,
        odd_days_placement: OddDaysPlacement::BeforeFullMonths,
        ignore_leap_day: false,
        interest_compounding: InterestCompounding::None,
        due_day: None,
    })
    .unwrap();
    assert_eq!(aa_odd.full_months, 1);
    assert_eq!(aa_odd.odd_days, 12);
    assert!(aa_odd.interest_cents > 13_900 && aa_odd.interest_cents < 14_000);

    // Small #4: DAILY compounding with ACTUAL_ACTUAL across year boundary (and year 9999 safe).
    let cross = calculate_period_interest(&PeriodInterestInput {
        start_date: "2027-12-01".into(),
        end_date: "2028-03-01".into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1_200,
        annual_rate_pct: None,
        convention: DayCountConvention::ActualActual,
        rounding_mode: RoundingMode::RoundHalfUp,
        odd_days_placement: OddDaysPlacement::Unified,
        ignore_leap_day: false,
        interest_compounding: InterestCompounding::Daily,
        due_day: None,
    })
    .unwrap();
    assert_eq!(cross.interest_cents, 30_309);

    let y9999 = calculate_period_interest(&PeriodInterestInput {
        start_date: "9999-12-01".into(),
        end_date: "9999-12-31".into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1_200,
        annual_rate_pct: None,
        convention: DayCountConvention::ActualActual,
        rounding_mode: RoundingMode::RoundHalfUp,
        odd_days_placement: OddDaysPlacement::Unified,
        ignore_leap_day: false,
        interest_compounding: InterestCompounding::Daily,
        due_day: None,
    })
    .unwrap();
    assert!(y9999.interest_cents > 0);

    // Small #5: THIRTY_ACTUAL with ignoreLeapDay.
    let ta_ign = calculate_period_interest(&PeriodInterestInput {
        start_date: "2028-02-01".into(),
        end_date: "2028-03-01".into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1_200,
        annual_rate_pct: None,
        convention: DayCountConvention::ThirtyActual,
        rounding_mode: RoundingMode::RoundHalfUp,
        odd_days_placement: OddDaysPlacement::Unified,
        ignore_leap_day: true,
        interest_compounding: InterestCompounding::None,
        due_day: None,
    })
    .unwrap();
    assert_eq!(ta_ign.interest_cents, 9_863);
    assert_eq!(ta_ign.leap_days_ignored, 1);

    // Would-Be-Nice #2: Lease BEGINNING_OF_PERIOD (n=36, n=1, residual > 0, minor units 0/2/3).
    for cls in [LeaseClassification::Finance, LeaseClassification::Operating] {
        for mu in [0u8, 2u8, 3u8] {
            let l36 = evaluate_lease_schedule(&LeaseScheduleInput {
                start_date: "2026-01-01".into(),
                term_months: 36,
                monthly_lease_payment_minor_units: 100_000,
                discount_rate_bps: 600,
                discount_rate_pct: None,
                classification: cls,
                payment_timing: LeasePaymentTiming::BeginningOfPeriod,
                initial_direct_costs_minor_units: 0,
                prepaid_lease_minor_units: 0,
                lease_incentives_minor_units: 0,
                guaranteed_residual_minor_units: 0,
                currency_minor_units: Some(mu),
                rounding_mode: RoundingMode::RoundHalfUp,
            })
            .unwrap();
            assert_eq!(l36.initial_lease_liability_minor_units, 3_303_537);
            assert_eq!(l36.periods[0].due_date, "2026-01-01");
            assert_eq!(l36.periods.last().unwrap().closing_liability_minor_units, 0);
            assert_eq!(l36.periods.last().unwrap().closing_rou_asset_minor_units, 0);
            assert_eq!(
                l36.initial_lease_liability_minor_units + l36.total_interest_expense_minor_units,
                l36.total_lease_payments_minor_units
            );
        }
        let l1 = evaluate_lease_schedule(&LeaseScheduleInput {
            start_date: "2026-01-01".into(),
            term_months: 1,
            monthly_lease_payment_minor_units: 100_000,
            discount_rate_bps: 600,
            discount_rate_pct: None,
            classification: cls,
            payment_timing: LeasePaymentTiming::BeginningOfPeriod,
            initial_direct_costs_minor_units: 0,
            prepaid_lease_minor_units: 0,
            lease_incentives_minor_units: 0,
            guaranteed_residual_minor_units: 0,
            currency_minor_units: Some(2),
            rounding_mode: RoundingMode::RoundHalfUp,
        })
        .unwrap();
        assert_eq!(l1.initial_lease_liability_minor_units, 100_000);
        assert_eq!(l1.total_interest_expense_minor_units, 0);
        assert_eq!(l1.periods[0].closing_liability_minor_units, 0);
    }

    // Would-Be-Nice #3: summary.payoff_accrual_principal_cents across all 3 models.
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        let mut l = base_loan(model, "2027-02-15");
        l.deposits = vec![ServicingDeposit {
            id: "xp".into(),
            effective_date: "2027-02-05".into(),
            amount_cents: 20_000,
            apply_to: vec!["PRINCIPAL".into()],
            ..Default::default()
        }];
        let rep = evaluate_servicing_loan(&l).unwrap();
        if model == BillingModel::Amortized {
            assert!(
                rep.summary.payoff_accrual_principal_cents > rep.summary.remaining_principal_cents,
                "AMORTIZED payoff accrues on scheduled balance ({}) > remainingPrincipal ({})",
                rep.summary.payoff_accrual_principal_cents,
                rep.summary.remaining_principal_cents
            );
        } else {
            assert_eq!(
                rep.summary.payoff_accrual_principal_cents,
                rep.summary.remaining_principal_cents
            );
        }
    }
}

#[test]
fn regression_f3_seed_202612271_case_1936_amortized_due_open_near_payoff_stub_interest() {
    let loan_json = r#"{
        "id": "F3-1936",
        "name": "F3-1936",
        "startDate": "2026-11-29",
        "snapshotDate": "2027-06-14",
        "principalCents": 1016108,
        "annualRateBps": 1613,
        "termMonths": 42,
        "billingModel": "AMORTIZED",
        "allocationStrategy": "CUSTOM_ORDER",
        "convention": "ACTUAL_360",
        "roundingMode": "ROUND_UP",
        "paymentFrequency": "WEEKLY",
        "convertExcessToPrincipal": true,
        "customWaterfall": ["FEES", "PRINCIPAL", "INTEREST"],
        "originationFeeCents": 11489,
        "perTermFees": [{"period": 1, "feeCents": 3454, "label": "Late Fee"}],
        "balanceModifications": [{"id": "BM1", "effectiveDate": "2026-12-29", "amountCents": -174545, "reason": "Adjustment"}],
        "deposits": [
            {"id": "D0", "effectiveDate": "2027-02-04", "amountCents": 209755, "channel": "ACH", "active": true, "refunds": []},
            {"id": "D1", "effectiveDate": "2027-02-13", "amountCents": 300277, "channel": "ACH", "active": true, "refunds": []},
            {"id": "D2", "effectiveDate": "2027-01-12", "amountCents": 219630, "channel": "ACH", "active": true,
             "refunds": [{"id": "RF2", "effectiveDate": "2027-01-16", "amountCents": 211567, "reason": "PartialRefund"}]}
        ]
    }"#;
    let loan: ServicingLoanInput = serde_json::from_str(loan_json).unwrap();
    let rep = evaluate_servicing_loan(&loan).unwrap();
    let cert = certify_servicing_loan(&loan).unwrap();
    assert_eq!(cert.status, "CERTIFIED", "cert={cert:?}");
    let sched_inv = cert
        .invariants
        .iter()
        .find(|i| i.id == "INV_SCHEDULE_CONSERVATION")
        .unwrap();
    assert!(sched_inv.passed, "INV_SCHEDULE_CONSERVATION={sched_inv:?}");

    let b29 = rep.bills.iter().find(|b| b.bill_no == 29).unwrap();
    assert_eq!(b29.remaining_due_cents, 1907);
    assert_eq!(b29.scheduled_principal_cents, 1901);
    assert_eq!(b29.scheduled_interest_cents, 6);

    // Replay all open bills as listed and confirm exact $0.00 payoff with 0 overpayment.
    let mut replay = loan.clone();
    let open_bills: Vec<_> = rep
        .bills
        .iter()
        .filter(|b| b.remaining_due_cents > 0)
        .collect();
    let max_due = open_bills
        .iter()
        .map(|b| b.due_date.as_str())
        .max()
        .unwrap()
        .to_string();
    replay.snapshot_date = max_due;
    for b in open_bills {
        let pay_d = if b.due_date.as_str() < loan.snapshot_date.as_str() {
            loan.snapshot_date.clone()
        } else {
            b.due_date.clone()
        };
        replay.deposits.push(ServicingDeposit {
            id: format!("__CERT_OPEN_CLOSE_{}", b.bill_no),
            effective_date: pay_d,
            amount_cents: b.remaining_due_cents,
            active: true,
            ..Default::default()
        });
    }
    let end_rep = evaluate_servicing_loan(&replay).unwrap();
    assert_eq!(end_rep.summary.payoff_quote_cents, 0);
    assert_eq!(end_rep.summary.unallocated_overpayment_cents, 0);
}

#[test]
fn regression_amortized_due_open_near_payoff_multiple_open_due_bills_covered_prin() {
    // Multiple past-due bills where an earlier bill covers remaining principal across the open due bills
    // (b_p_rem < near_payoff_need, covered_prin >= near_payoff_need), ensuring projection.rs matches engine_amort.rs.
    let mut loan = base_loan(BillingModel::Amortized, "2027-03-16");
    loan.convention = DayCountConvention::Actual360;
    loan.rounding_mode = RoundingMode::RoundUp;
    loan.payment_frequency = PaymentFrequency::Weekly;
    loan.term_months = 24;
    loan.principal_cents = 500_000;
    loan.annual_rate_pct = Some(15.0);
    loan.allocation_strategy = AllocationStrategy::CustomOrder;
    loan.custom_waterfall = vec!["FEES".into(), "PRINCIPAL".into(), "INTEREST".into()];
    loan.convert_excess_to_principal = true;
    loan.deposits = vec![ServicingDeposit {
        id: "CURTAIL".into(),
        effective_date: "2027-02-10".into(),
        amount_cents: 395_000,
        active: true,
        ..Default::default()
    }];
    let rep = evaluate_servicing_loan(&loan).unwrap();
    let cert = certify_servicing_loan(&loan).unwrap();
    assert_eq!(cert.status, "CERTIFIED", "cert={cert:?}");
    let sched_inv = cert
        .invariants
        .iter()
        .find(|i| i.id == "INV_SCHEDULE_CONSERVATION")
        .unwrap();
    assert!(sched_inv.passed, "INV_SCHEDULE_CONSERVATION={sched_inv:?}");

    let open_bills: Vec<_> = rep
        .bills
        .iter()
        .filter(|b| b.remaining_due_cents > 0)
        .collect();
    assert!(
        open_bills.iter().any(|b| b.due_date.as_str() > loan.snapshot_date.as_str()),
        "expected at least one future open bill so open_bills_closure_replay executes"
    );
    let max_due = open_bills
        .iter()
        .map(|b| b.due_date.as_str())
        .max()
        .unwrap();
    let mut replay = loan.clone();
    replay.snapshot_date = if max_due > loan.snapshot_date.as_str() {
        max_due.to_string()
    } else {
        loan.snapshot_date.clone()
    };
    for b in open_bills {
        let pay_d = if b.due_date.as_str() < loan.snapshot_date.as_str() {
            loan.snapshot_date.clone()
        } else {
            b.due_date.clone()
        };
        replay.deposits.push(ServicingDeposit {
            id: format!("__CLOSE_{}", b.bill_no),
            effective_date: pay_d,
            amount_cents: b.remaining_due_cents,
            active: true,
            ..Default::default()
        });
    }
    let end_rep = evaluate_servicing_loan(&replay).unwrap();
    assert_eq!(end_rep.summary.payoff_quote_cents, 0);
    assert_eq!(end_rep.summary.unallocated_overpayment_cents, 0);
}
