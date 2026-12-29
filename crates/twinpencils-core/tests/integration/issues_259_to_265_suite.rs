//! Comprehensive regression, boundary, control, and tamper-killer tests for GitHub issues #259–#265.

use twinpencils_core::calendar::DayCountConvention;
use twinpencils_core::dsi::{evaluate_dsi_three_view, DsiReamortInput, DsiReceipt};
use twinpencils_core::fee_ledger::{
    replay_fee_ledger, FeeCalculationRule, FeeLedgerContract, FeeLedgerEvent, FeeLedgerInput,
    FeeRuleDefinition,
};
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{
    evaluate_servicing_loan, AllocationStrategy, BillingModel, LateFeeCalcMode,
    ModifyPastDueBillsRule, ModifyUnpaidInterestRule, PartialMonthRule, PaymentFrequency,
    RefundMode, ServicingBalanceMod, ServicingChange, ServicingDeposit, ServicingLateFeeCalculation,
    ServicingLateFeeRule, ServicingLoanInput, ServicingOpeningState, ServicingOpeningUnpaidBill,
    ServicingRefund,
};
use twinpencils_core::verify::{
    explain_loan_differences, verify_loan, Loan, LoanCase, LoanPayment, Posting,
};

fn late_fee_rule_15_grace_5() -> FeeRuleDefinition {
    FeeRuleDefinition {
        code: "LATE".into(),
        label: "Late fee".into(),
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

#[test]
fn issue_259_pre_maturity_rule_l1_handoff_preserves_original_threshold_base() {
    for model in [BillingModel::DailySimpleInterest, BillingModel::MonthlyOnBalance] {
        let base = ServicingLoanInput {
            id: "A259".into(),
            name: "A".into(),
            billing_model: model,
            start_date: "2026-01-01".into(),
            snapshot_date: "2026-05-01".into(),
            principal_cents: 100_000,
            annual_rate_pct: Some(12.0),
            term_months: 2,
            contract_payment_cents: Some(101_000),
            convention: DayCountConvention::Thirty360,
            rounding_mode: RoundingMode::RoundHalfUp,
            allocation_strategy: AllocationStrategy::Fifo,
            delinquency_threshold_pct_bps: Some(9_000),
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
            deposits: vec![ServicingDeposit {
                id: "p".into(),
                amount_cents: 95_000,
                effective_date: "2026-02-01".into(),
                ..Default::default()
            }],
            ..Default::default()
        };

        let full = evaluate_servicing_loan(&base).unwrap();
        assert_eq!(full.summary.payoff_quote_cents, 6_180, "{model:?}");
        assert_eq!(full.summary.unpaid_fees_cents, 0, "{model:?}");
        assert_eq!(full.summary.total_past_due_cents, 0, "{model:?}");
        assert_eq!(full.highlights.days_past_due, 0, "{model:?}");
        assert!(full.late_fees.is_empty(), "{model:?}");
        assert_eq!(certify_servicing_loan(&base).unwrap().status, "CERTIFIED");

        // All pre- and post-maturity cuts must match uninterrupted exactly.
        for cut in [
            "2026-02-01",
            "2026-02-15",
            "2026-02-28",
            "2026-03-01",
            "2026-03-02",
            "2026-03-12",
        ] {
            let mut before = base.clone();
            before.snapshot_date = cut.into();
            let s = evaluate_servicing_loan(&before).unwrap().closing_snapshot;
            let mut resumed_in = base.clone();
            resumed_in.opening = Some(s.clone());
            resumed_in.start_date = s.as_of.clone();
            resumed_in.principal_cents = s.principal_cents;
            resumed_in.term_months = s.payments_left;
            resumed_in.contract_payment_cents = s.regular_payment_cents;
            resumed_in.payment_frequency = s.payment_frequency.unwrap_or(base.payment_frequency);
            resumed_in.deposits = Vec::new();

            let r = evaluate_servicing_loan(&resumed_in).unwrap();
            assert_eq!(r.summary.payoff_quote_cents, 6_180, "{model:?} cut={cut}");
            assert_eq!(r.summary.unpaid_fees_cents, 0, "{model:?} cut={cut}");
            assert_eq!(r.summary.total_past_due_cents, 0, "{model:?} cut={cut}");
            assert_eq!(r.highlights.days_past_due, 0, "{model:?} cut={cut}");
            assert!(r.late_fees.is_empty(), "{model:?} cut={cut}");
            assert_eq!(
                certify_servicing_loan(&resumed_in).unwrap().status,
                "CERTIFIED",
                "{model:?} cut={cut}"
            );
        }

        // Multi-hop handoff: 2026-02-01 -> 2026-02-15 -> 2026-02-28 -> 2026-05-01.
        let mut hop_in = base.clone();
        for hop in ["2026-02-01", "2026-02-15", "2026-02-28"] {
            let mut step = hop_in.clone();
            step.snapshot_date = hop.into();
            let s = evaluate_servicing_loan(&step).unwrap().closing_snapshot;
            hop_in = base.clone();
            hop_in.opening = Some(s.clone());
            hop_in.start_date = s.as_of.clone();
            hop_in.principal_cents = s.principal_cents;
            hop_in.term_months = s.payments_left;
            hop_in.contract_payment_cents = s.regular_payment_cents;
            hop_in.payment_frequency = s.payment_frequency.unwrap_or(base.payment_frequency);
            hop_in.deposits = Vec::new();
        }
        let hop_res = evaluate_servicing_loan(&hop_in).unwrap();
        assert_eq!(hop_res.summary.payoff_quote_cents, 6_180, "{model:?} multi-hop");
        assert_eq!(hop_res.summary.unpaid_fees_cents, 0, "{model:?} multi-hop");
        assert_eq!(hop_res.highlights.days_past_due, 0, "{model:?} multi-hop");

        // Control: $900 receipt leaves $110 principal (> $101 tolerance), both paths agree at $143.30.
        let mut short_base = base.clone();
        short_base.deposits[0].amount_cents = 90_000;
        let short_full = evaluate_servicing_loan(&short_base).unwrap();
        assert_eq!(short_full.summary.payoff_quote_cents, 14_330, "{model:?} short");
        let mut short_pre = short_base.clone();
        short_pre.snapshot_date = "2026-02-28".into();
        let ss = evaluate_servicing_loan(&short_pre).unwrap().closing_snapshot;
        let mut short_res = short_base.clone();
        short_res.opening = Some(ss.clone());
        short_res.start_date = ss.as_of.clone();
        short_res.principal_cents = ss.principal_cents;
        short_res.term_months = ss.payments_left;
        short_res.contract_payment_cents = ss.regular_payment_cents;
        short_res.payment_frequency = ss.payment_frequency.unwrap_or(base.payment_frequency);
        short_res.deposits = Vec::new();
        let sr = evaluate_servicing_loan(&short_res).unwrap();
        assert_eq!(sr.summary.payoff_quote_cents, 14_330, "{model:?} short resumed");
        assert_eq!(sr.summary.unpaid_fees_cents, short_full.summary.unpaid_fees_cents);
        assert_eq!(sr.highlights.days_past_due, short_full.highlights.days_past_due);
    }

    // Negative validation: originalTotalDueCents < remainingCents fails closed in setup & verifier.
    let bad_open = ServicingOpeningState {
        as_of: "2026-02-28".into(),
        principal_cents: 6_000,
        payments_left: 1,
        next_due_date: "2026-03-01".into(),
        unpaid_bills: vec![ServicingOpeningUnpaidBill {
            due_date: "2026-02-01".into(),
            remaining_cents: 6_000,
            original_total_due_cents: Some(5_999),
            ..Default::default()
        }],
        ..Default::default()
    };
    let bad_in = ServicingLoanInput {
        id: "BAD259".into(),
        name: "BAD".into(),
        start_date: "2026-02-28".into(),
        snapshot_date: "2026-05-01".into(),
        principal_cents: 6_000,
        term_months: 1,
        annual_rate_pct: Some(12.0),
        billing_model: BillingModel::DailySimpleInterest,
        convention: DayCountConvention::Thirty360,
        opening: Some(bad_open),
        ..Default::default()
    };
    assert!(evaluate_servicing_loan(&bad_in).is_err());

    // Tamper killer on verify_servicing_report_invariants.
    let valid = ServicingLoanInput {
        id: "OK259".into(),
        name: "OK".into(),
        start_date: "2026-01-01".into(),
        snapshot_date: "2026-02-28".into(),
        principal_cents: 100_000,
        annual_rate_pct: Some(12.0),
        term_months: 2,
        contract_payment_cents: Some(101_000),
        billing_model: BillingModel::DailySimpleInterest,
        convention: DayCountConvention::Thirty360,
        delinquency_threshold_pct_bps: Some(9_000),
        deposits: vec![ServicingDeposit {
            id: "p".into(),
            amount_cents: 95_000,
            effective_date: "2026-02-01".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    let mut tampered = evaluate_servicing_loan(&valid).unwrap();
    assert_eq!(
        tampered.closing_snapshot.unpaid_bills[0].original_total_due_cents,
        Some(101_000)
    );
    tampered.closing_snapshot.unpaid_bills[0].original_total_due_cents = Some(5_000);
    assert_eq!(
        verify_servicing_report_invariants(&valid, &tampered)
            .unwrap()
            .status,
        "INVARIANT_FAILED"
    );
}

#[test]
fn issue_260_dsi_feb_modify_anchor_synced_before_forward_refund() {
    for start_date in ["2026-01-28", "2026-01-29", "2026-01-30", "2026-01-31"] {
        let day = "2026-02-28";
        let base = |n: i64| ServicingLoanInput {
            id: "A260".into(),
            name: "A".into(),
            start_date: start_date.into(),
            snapshot_date: day.into(),
            principal_cents: 100_000,
            annual_rate_pct: Some(12.0),
            term_months: 12,
            billing_model: BillingModel::DailySimpleInterest,
            convention: DayCountConvention::Thirty360,
            rounding_mode: RoundingMode::RoundHalfUp,
            allocation_strategy: AllocationStrategy::Fifo,
            changes: vec![ServicingChange::Modify {
                id: "m".into(),
                effective_date: "2026-02-02".into(),
                entered_date: None,
                first_due_date: day.into(),
                annual_rate_bps: None,
                annual_rate_pct: None,
                payments: Some(10),
                payment_cents: None,
                unpaid_interest: ModifyUnpaidInterestRule::Forgive,
                past_due_bills: ModifyPastDueBillsRule::Keep,
                set_aside_cents: None,
                ignore_floor: false,
                ignore_cap: false,
                reason: String::new(),
            }],
            deposits: vec![ServicingDeposit {
                id: "p".into(),
                effective_date: start_date.into(),
                amount_cents: 10_000,
                refunds: if n > 0 {
                    vec![ServicingRefund {
                        id: "r".into(),
                        effective_date: day.into(),
                        amount_cents: n,
                        mode: RefundMode::CashRefund,
                        ..Default::default()
                    }]
                } else {
                    Vec::new()
                },
                ..Default::default()
            }],
            ..Default::default()
        };
        let r0 = evaluate_servicing_loan(&base(0)).unwrap();
        let a0 = r0.accrual_lines.last().unwrap();
        assert_eq!(a0.days, 26, "start={start_date} n=0");
        assert_eq!(a0.interest_cents, 780, "start={start_date} n=0");
        for n in [1, 5_000, 10_000] {
            let rn = evaluate_servicing_loan(&base(n)).unwrap();
            let an = rn.accrual_lines.last().unwrap();
            assert_eq!(an.days, 26, "start={start_date} n={n}");
            assert_eq!(an.interest_cents, 780, "start={start_date} n={n}");
            assert_eq!(
                rn.summary.payoff_quote_cents - r0.summary.payoff_quote_cents,
                n,
                "start={start_date} n={n} payoff delta must equal refund"
            );
            assert_eq!(certify_servicing_loan(&base(n)).unwrap().status, "CERTIFIED");
        }
    }

    // Also cover refund occurring before a subsequent payment (engine_dsi mid-loop path).
    let mid = ServicingLoanInput {
        id: "M260".into(),
        name: "M".into(),
        start_date: "2026-01-30".into(),
        snapshot_date: "2026-03-10".into(),
        principal_cents: 100_000,
        annual_rate_pct: Some(12.0),
        term_months: 12,
        billing_model: BillingModel::DailySimpleInterest,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfUp,
        allocation_strategy: AllocationStrategy::Fifo,
        changes: vec![ServicingChange::Modify {
            id: "m".into(),
            effective_date: "2026-02-02".into(),
            entered_date: None,
            first_due_date: "2026-02-28".into(),
            annual_rate_bps: None,
            annual_rate_pct: None,
            payments: Some(10),
            payment_cents: None,
            unpaid_interest: ModifyUnpaidInterestRule::Forgive,
            past_due_bills: ModifyPastDueBillsRule::Keep,
            set_aside_cents: None,
            ignore_floor: false,
            ignore_cap: false,
            reason: String::new(),
        }],
        deposits: vec![
            ServicingDeposit {
                id: "p1".into(),
                effective_date: "2026-01-30".into(),
                amount_cents: 10_000,
                refunds: vec![ServicingRefund {
                    id: "r".into(),
                    effective_date: "2026-02-28".into(),
                    amount_cents: 1,
                    mode: RefundMode::CashRefund,
                    ..Default::default()
                }],
                ..Default::default()
            },
            ServicingDeposit {
                id: "p2".into(),
                effective_date: "2026-03-05".into(),
                amount_cents: 5_000,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let mut mid0 = mid.clone();
    mid0.deposits[0].refunds.clear();
    let mr0 = evaluate_servicing_loan(&mid0).unwrap();
    let mr1 = evaluate_servicing_loan(&mid).unwrap();
    assert_eq!(mr1.summary.payoff_quote_cents - mr0.summary.payoff_quote_cents, 1);
    assert_eq!(certify_servicing_loan(&mid).unwrap().status, "CERTIFIED");
}

#[test]
fn issue_261_fee_ledger_final_obligation_clears_late_fee_guard() {
    let run = |principal: i64, p3_parts: Vec<(&str, i64)>, fee_period: u32, fee_date: &str| {
        let mut events = vec![
            FeeLedgerEvent::Payment {
                id: "p1".into(),
                period: 1,
                sequence: 1,
                effective_date: "2026-02-01".into(),
                channel: None,
                amount_cents: 40_001,
            },
            FeeLedgerEvent::Payment {
                id: "p2".into(),
                period: 2,
                sequence: 2,
                effective_date: "2026-03-01".into(),
                channel: None,
                amount_cents: 40_001,
            },
        ];
        let mut seq = 3usize;
        for (i, (d, amt)) in p3_parts.into_iter().enumerate() {
            events.push(FeeLedgerEvent::Payment {
                id: format!("p3_{i}"),
                period: 3,
                sequence: seq,
                effective_date: d.into(),
                channel: None,
                amount_cents: amt,
            });
            seq += 1;
        }
        events.push(FeeLedgerEvent::FeeAssess {
            id: "F".into(),
            period: fee_period,
            sequence: seq,
            effective_date: fee_date.into(),
            channel: None,
            reason: None,
            fee_code: "LATE".into(),
            amount_cents: 1_500,
        });
        replay_fee_ledger(&FeeLedgerInput {
            version: "fee-ledger.v1".into(),
            loan_id: "L261".into(),
            as_of: fee_date.into(),
            contract: FeeLedgerContract {
                start_date: "2026-01-01".into(),
                term_months: 3,
                annual_rate_bps: 0,
                annual_rate_pct: None,
                principal_cents: principal,
                waterfall: "INTEREST_FEES_PRINCIPAL".into(),
                fee_rules: vec![late_fee_rule_15_grace_5()],
            },
            events,
        })
    };

    // 101 principal pairs: (119_702 + 3k, 119_703 + 3k) paying exact regular payment on time.
    for k in 0..=100i64 {
        let p_a = 119_702 + 3 * k;
        let p_b = 119_703 + 3 * k;
        let reg = p_b / 3;
        let make = |p: i64| {
            replay_fee_ledger(&FeeLedgerInput {
                version: "fee-ledger.v1".into(),
                loan_id: "P".into(),
                as_of: "2026-04-07".into(),
                contract: FeeLedgerContract {
                    start_date: "2026-01-01".into(),
                    term_months: 3,
                    annual_rate_bps: 0,
                    annual_rate_pct: None,
                    principal_cents: p,
                    waterfall: "INTEREST_FEES_PRINCIPAL".into(),
                    fee_rules: vec![late_fee_rule_15_grace_5()],
                },
                events: vec![
                    FeeLedgerEvent::Payment {
                        id: "p1".into(),
                        period: 1,
                        sequence: 1,
                        effective_date: "2026-02-01".into(),
                        channel: None,
                        amount_cents: reg,
                    },
                    FeeLedgerEvent::Payment {
                        id: "p2".into(),
                        period: 2,
                        sequence: 2,
                        effective_date: "2026-03-01".into(),
                        channel: None,
                        amount_cents: reg,
                    },
                    FeeLedgerEvent::Payment {
                        id: "p3".into(),
                        period: 3,
                        sequence: 3,
                        effective_date: "2026-04-01".into(),
                        channel: None,
                        amount_cents: reg,
                    },
                    FeeLedgerEvent::FeeAssess {
                        id: "F".into(),
                        period: 3,
                        sequence: 4,
                        effective_date: "2026-04-07".into(),
                        channel: None,
                        reason: None,
                        fee_code: "LATE".into(),
                        amount_cents: 1_500,
                    },
                ],
            })
        };
        assert_eq!(make(p_a)["status"], "RULE_VIOLATION", "k={k} p_a={p_a}");
        assert_eq!(make(p_b)["status"], "RULE_VIOLATION", "k={k} p_b={p_b}");
    }

    // Exact payoff, extra cash, split on-time -> blocked.
    assert_eq!(
        run(120_002, vec![("2026-04-01", 40_000)], 3, "2026-04-07")["status"],
        "RULE_VIOLATION"
    );
    assert_eq!(
        run(120_002, vec![("2026-04-01", 40_001)], 3, "2026-04-07")["status"],
        "RULE_VIOLATION"
    );
    assert_eq!(
        run(
            120_002,
            vec![("2026-04-01", 25_000), ("2026-04-05", 15_000)],
            3,
            "2026-04-07"
        )["status"],
        "RULE_VIOLATION"
    );
    // 1¢ short -> allowed.
    assert_eq!(
        run(120_002, vec![("2026-04-01", 39_999)], 3, "2026-04-07")["status"],
        "CALCULATED"
    );
    // Paid off only after grace (2026-04-07 > 2026-04-06) -> allowed.
    assert_eq!(
        run(120_002, vec![("2026-04-07", 40_000)], 3, "2026-04-08")["status"],
        "CALCULATED"
    );

    // Missed period 1 paid off later in period 3 -> period 1 late fee still allowed!
    let missed_p1 = replay_fee_ledger(&FeeLedgerInput {
        version: "fee-ledger.v1".into(),
        loan_id: "M1".into(),
        as_of: "2026-04-07".into(),
        contract: FeeLedgerContract {
            start_date: "2026-01-01".into(),
            term_months: 3,
            annual_rate_bps: 0,
            annual_rate_pct: None,
            principal_cents: 120_002,
            waterfall: "INTEREST_FEES_PRINCIPAL".into(),
            fee_rules: vec![late_fee_rule_15_grace_5()],
        },
        events: vec![
            FeeLedgerEvent::Payment {
                id: "p3".into(),
                period: 3,
                sequence: 1,
                effective_date: "2026-04-01".into(),
                channel: None,
                amount_cents: 120_002,
            },
            FeeLedgerEvent::FeeAssess {
                id: "F1".into(),
                period: 1,
                sequence: 2,
                effective_date: "2026-04-07".into(),
                channel: None,
                reason: None,
                fee_code: "LATE".into(),
                amount_cents: 1_500,
            },
        ],
    });
    assert_eq!(missed_p1["status"], "CALCULATED");
}

#[test]
fn issue_262_mob_semi_monthly_icma_split_whole_period_satisfies_law_4() {
    let base = ServicingLoanInput {
        id: "A262".into(),
        name: "A".into(),
        principal_cents: 1_000_000,
        annual_rate_pct: Some(12.0),
        start_date: "2025-05-23".into(),
        snapshot_date: "2025-06-08".into(),
        term_months: 12,
        convention: DayCountConvention::ActualActualIcma,
        rounding_mode: RoundingMode::RoundHalfUp,
        allocation_strategy: AllocationStrategy::Fifo,
        payment_frequency: PaymentFrequency::SemiMonthly,
        due_days: Some([8, 23]),
        billing_model: BillingModel::MonthlyOnBalance,
        early_payment_window_days: Some(0),
        partial_months: PartialMonthRule::ByDays,
        ..Default::default()
    };
    let no_pay = evaluate_servicing_loan(&base).unwrap();
    assert_eq!(no_pay.summary.payoff_quote_cents, 1_005_000);
    assert_eq!(certify_servicing_loan(&base).unwrap().status, "CERTIFIED");

    // All 15 payment dates May 24 .. June 7 must strictly lower payoff <= $10,049.00.
    for day in 1..=15i64 {
        let pay_date = if 23 + day <= 31 {
            format!("2025-05-{:02}", 23 + day)
        } else {
            format!("2025-06-{:02}", 23 + day - 31)
        };
        let mut paid = base.clone();
        paid.deposits = vec![ServicingDeposit {
            id: "p".into(),
            effective_date: pay_date.clone(),
            amount_cents: 100,
            ..Default::default()
        }];
        let r = evaluate_servicing_loan(&paid).unwrap();
        assert!(
            r.summary.payoff_quote_cents < no_pay.summary.payoff_quote_cents,
            "pay_date={pay_date} payoff={} >= {}",
            r.summary.payoff_quote_cents,
            no_pay.summary.payoff_quote_cents
        );
        assert!(
            r.summary.payoff_quote_cents <= 1_004_900,
            "pay_date={pay_date} payoff={}",
            r.summary.payoff_quote_cents
        );
        assert_eq!(
            certify_servicing_loan(&paid).unwrap().status,
            "CERTIFIED",
            "pay_date={pay_date}"
        );

        // Mid-period handoff parity on the payment date itself.
        let mut pre = paid.clone();
        pre.snapshot_date = pay_date.clone();
        let snap = evaluate_servicing_loan(&pre).unwrap().closing_snapshot;
        let mut resumed = paid.clone();
        resumed.opening = Some(snap.clone());
        resumed.start_date = snap.as_of.clone();
        resumed.principal_cents = snap.principal_cents;
        resumed.term_months = snap.payments_left;
        resumed.contract_payment_cents = snap.regular_payment_cents;
        resumed.payment_frequency = snap.payment_frequency.unwrap_or(base.payment_frequency);
        resumed.deposits = Vec::new();
        let rr = evaluate_servicing_loan(&resumed).unwrap();
        assert_eq!(
            rr.summary.payoff_quote_cents, r.summary.payoff_quote_cents,
            "pay_date={pay_date} handoff"
        );
    }
}

#[test]
fn issue_263_dsi_three_view_maturity_receipt_sweep_conserves_days_and_interest() {
    for amount_cents in 40_703..=40_903i64 {
        let r = evaluate_dsi_three_view(&DsiReamortInput {
            start_date: "2026-01-01".into(),
            as_of_date: "2026-04-01".into(),
            principal_cents: 120_000,
            annual_rate_bps: 1_200,
            annual_rate_pct: None,
            term_months: 3,
            convention: DayCountConvention::Thirty360,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: Vec::new(),
            payments: vec![DsiReceipt {
                id: "p".into(),
                date: "2026-04-01".into(),
                amount_cents,
                principal_only: false,
            }],
        })
        .unwrap();
        assert!(
            r.rows.iter().all(|row| row.re_amortized_dsi_days >= 0),
            "amount={amount_cents} negative days: {:?}",
            r.rows.iter().map(|x| x.re_amortized_dsi_days).collect::<Vec<_>>()
        );
        assert_eq!(r.re_amortized_total_interest_cents, 3_600, "amount={amount_cents}");
        let re_prin: i64 = r.rows.iter().map(|row| row.re_amortized_principal_cents).sum();
        assert_eq!(re_prin, 120_000, "amount={amount_cents}");
    }

    // $420 on April 1 and $816.06 on April 1 -> $36.00; $420 on March 1 -> $32.04.
    for (pay_date, amt, exp_int) in [
        ("2026-04-01", 42_000, 3_600),
        ("2026-04-01", 81_606, 3_600),
        ("2026-03-01", 42_000, 3_204),
    ] {
        let r = evaluate_dsi_three_view(&DsiReamortInput {
            start_date: "2026-01-01".into(),
            as_of_date: "2026-04-01".into(),
            principal_cents: 120_000,
            annual_rate_bps: 1_200,
            annual_rate_pct: None,
            term_months: 3,
            convention: DayCountConvention::Thirty360,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: Vec::new(),
            payments: vec![DsiReceipt {
                id: "p".into(),
                date: pay_date.into(),
                amount_cents: amt,
                principal_only: false,
            }],
        })
        .unwrap();
        assert!(r.rows.iter().all(|row| row.re_amortized_dsi_days >= 0));
        assert_eq!(r.re_amortized_total_interest_cents, exp_int, "{pay_date} {amt}");
        let re_prin: i64 = r.rows.iter().map(|row| row.re_amortized_principal_cents).sum();
        assert_eq!(re_prin, 120_000);
    }
}

#[test]
fn issue_264_zero_principal_handoff_with_unpaid_interest_resumes_cleanly() {
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        for amount_cents in [99_999, 100_000, 100_001, 100_999, 101_000] {
            let x = ServicingLoanInput {
                id: "A264".into(),
                name: "A".into(),
                billing_model: model,
                start_date: "2026-01-01".into(),
                snapshot_date: "2026-02-02".into(),
                principal_cents: 100_000,
                annual_rate_bps: 1_200,
                term_months: 1,
                convention: DayCountConvention::Thirty360,
                rounding_mode: RoundingMode::RoundHalfUp,
                allocation_strategy: AllocationStrategy::CustomOrder,
                custom_waterfall: vec!["PRINCIPAL".into(), "INTEREST".into(), "FEES".into()],
                deposits: vec![ServicingDeposit {
                    id: "P".into(),
                    effective_date: "2026-02-01".into(),
                    amount_cents,
                    ..Default::default()
                }],
                ..Default::default()
            };
            let s = evaluate_servicing_loan(&x).unwrap().closing_snapshot;
            let mut full = x.clone();
            full.snapshot_date = "2026-03-01".into();
            let direct = evaluate_servicing_loan(&full).unwrap();

            let mut next = x.clone();
            next.opening = Some(s.clone());
            next.start_date = s.as_of.clone();
            next.principal_cents = s.principal_cents;
            next.term_months = s.payments_left;
            next.contract_payment_cents = s.regular_payment_cents;
            next.payment_frequency = s.payment_frequency.unwrap_or(x.payment_frequency);
            next.deposits = Vec::new();
            next.snapshot_date = "2026-03-01".into();

            let resumed = evaluate_servicing_loan(&next).unwrap();
            assert_eq!(
                resumed.summary.remaining_principal_cents,
                direct.summary.remaining_principal_cents,
                "{model:?} {amount_cents}"
            );
            assert_eq!(
                resumed.summary.payoff_quote_cents,
                direct.summary.payoff_quote_cents,
                "{model:?} {amount_cents}"
            );
            assert_eq!(
                resumed.summary.accrued_interest_to_snapshot_cents,
                direct.summary.accrued_interest_to_snapshot_cents,
                "{model:?} {amount_cents}"
            );
            assert_eq!(
                certify_servicing_loan(&next).unwrap().status,
                "CERTIFIED",
                "{model:?} {amount_cents}"
            );
        }
    }

    // Negative rejections: fresh zero-principal origination, op.principal_cents > 0 with input == 0,
    // and unpaidBills claiming nonzero principal with principal_cents == 0.
    let fresh_zero = ServicingLoanInput {
        id: "Z1".into(),
        name: "Z".into(),
        start_date: "2026-01-01".into(),
        snapshot_date: "2026-02-01".into(),
        principal_cents: 0,
        term_months: 12,
        billing_model: BillingModel::DailySimpleInterest,
        ..Default::default()
    };
    assert!(evaluate_servicing_loan(&fresh_zero).is_err());

    let mut mismatch_open = fresh_zero.clone();
    mismatch_open.term_months = 0;
    mismatch_open.opening = Some(ServicingOpeningState {
        as_of: "2026-01-01".into(),
        principal_cents: 100,
        payments_left: 0,
        next_due_date: String::new(),
        ..Default::default()
    });
    assert!(evaluate_servicing_loan(&mismatch_open).is_err());

    let mut nonzero_bill_prin = fresh_zero.clone();
    nonzero_bill_prin.term_months = 0;
    nonzero_bill_prin.opening = Some(ServicingOpeningState {
        as_of: "2026-01-01".into(),
        principal_cents: 0,
        payments_left: 0,
        next_due_date: String::new(),
        unpaid_bills: vec![ServicingOpeningUnpaidBill {
            due_date: "2026-01-01".into(),
            remaining_cents: 1_000,
            remaining_principal_cents: Some(500),
            remaining_interest_cents: Some(500),
            ..Default::default()
        }],
        ..Default::default()
    });
    assert!(evaluate_servicing_loan(&nonzero_bill_prin).is_err());
}

#[test]
fn issue_265_explain_loan_differences_principal_only_carry_and_sweep() {
    let date = "2026-02-01";
    let make_case = |p_cents: i64, q_po: bool, q_int_cents: i64| LoanCase {
        loan: Loan {
            id: "A265".into(),
            start_date: "2026-01-01".into(),
            loan_amount: 1_000.0,
            annual_interest_rate: 0.12,
            annual_rate_pct: None,
            term: 12,
            billing_model: Some(BillingModel::DailySimpleInterest),
            convention: Some(DayCountConvention::Thirty360),
            rounding_mode: None,
            contract_payment_cents: None,
            tolerance_cents: None,
            due_day: None,
            first_due_date: None,
            due_dates: Vec::new(),
            due_date_overrides: Vec::new(),
            interest_rounding_rule: None,
            rate_changes: Vec::new(),
            fees: Vec::new(),
            early_payment_window_days: None,
            regular_payments_count_from: None,
            payments: vec![
                LoanPayment {
                    id: "p".into(),
                    date: date.into(),
                    amount: (p_cents as f64) / 100.0,
                    principal_only: true,
                },
                LoanPayment {
                    id: "q".into(),
                    date: date.into(),
                    amount: 100.0,
                    principal_only: q_po,
                },
            ],
        },
        reported: [
            (
                "p".into(),
                Posting {
                    fees: 0.0,
                    principal: (p_cents as f64) / 100.0,
                    interest: 0.0,
                    balance: ((100_000 - p_cents) as f64) / 100.0,
                },
            ),
            (
                "q".into(),
                Posting {
                    fees: 0.0,
                    principal: ((10_000 - q_int_cents) as f64) / 100.0,
                    interest: (q_int_cents as f64) / 100.0,
                    balance: ((100_000 - p_cents - (10_000 - q_int_cents)) as f64) / 100.0,
                },
            ),
        ]
        .into_iter()
        .collect(),
        seed: None,
    };

    // Exact 5-row matrix from #265.
    let c0 = make_case(100, true, 0);
    assert_eq!(verify_loan(&c0, date).unwrap().ending_balance_delta, 0.0);
    assert_eq!(explain_loan_differences(&c0, date).unwrap().primary_cause, None);

    let c1 = make_case(100, true, 100);
    assert_eq!(verify_loan(&c1, date).unwrap().ending_balance_delta, 1.0);
    let e1 = explain_loan_differences(&c1, date).unwrap();
    assert_ne!(e1.primary_cause.as_deref(), Some("PRINCIPAL_ONLY_IGNORED"));

    let c10 = make_case(100, true, 1_000);
    assert_eq!(verify_loan(&c10, date).unwrap().ending_balance_delta, 10.0);
    let e10 = explain_loan_differences(&c10, date).unwrap();
    assert_eq!(e10.primary_cause.as_deref(), Some("PRINCIPAL_ONLY_IGNORED"));

    let ord_10 = make_case(100, false, 1_000);
    assert_eq!(verify_loan(&ord_10, date).unwrap().ending_balance_delta, 0.0);
    assert_eq!(explain_loan_differences(&ord_10, date).unwrap().primary_cause, None);

    // Full 1¢..=999¢ sweep: zero false positives, 999 exact detections, 999 clean matches.
    for p_cents in 1..=999i64 {
        let ok = make_case(p_cents, true, 0);
        assert_eq!(explain_loan_differences(&ok, date).unwrap().primary_cause, None);

        let fp = make_case(p_cents, true, p_cents);
        assert_ne!(
            explain_loan_differences(&fp, date).unwrap().primary_cause.as_deref(),
            Some("PRINCIPAL_ONLY_IGNORED"),
            "false positive at p_cents={p_cents}"
        );

        let exact = make_case(p_cents, true, 1_000);
        assert_eq!(
            explain_loan_differences(&exact, date).unwrap().primary_cause.as_deref(),
            Some("PRINCIPAL_ONLY_IGNORED"),
            "missed detection at p_cents={p_cents}"
        );
    }
}

#[test]
fn self_discovered_amortized_post_maturity_multi_payment_and_refund_conservation() {
    // 1. Exact F3-1116 (seed 202612313): AMORTIZED, LIFO, WEEKLY, 30/360, negative BM1,
    //    pre-mat D1, post-mat D3, post-mat D2 with partial refund RF2=2851, post-mat payoff D0.
    let f3_1116 = ServicingLoanInput {
        id: "F3-1116".into(),
        name: "PropLoan".into(),
        start_date: "2023-05-15".into(),
        snapshot_date: "2023-12-01".into(),
        principal_cents: 1_861_294,
        annual_rate_bps: 1_888,
        term_months: 16,
        billing_model: BillingModel::Amortized,
        allocation_strategy: AllocationStrategy::Lifo,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfEven,
        payment_frequency: PaymentFrequency::Weekly,
        balance_modifications: vec![ServicingBalanceMod {
            id: "BM1".into(),
            effective_date: "2023-06-15".into(),
            amount_cents: -292_155,
            reason: "Adjustment".into(),
            ..Default::default()
        }],
        deposits: vec![
            ServicingDeposit {
                id: "D0".into(),
                effective_date: "2023-11-27".into(),
                amount_cents: 531_716,
                channel: "ACH".into(),
                ..Default::default()
            },
            ServicingDeposit {
                id: "D1".into(),
                effective_date: "2023-08-13".into(),
                amount_cents: 503_656,
                channel: "ACH".into(),
                ..Default::default()
            },
            ServicingDeposit {
                id: "D2".into(),
                effective_date: "2023-11-19".into(),
                amount_cents: 106_652,
                channel: "ACH".into(),
                refunds: vec![ServicingRefund {
                    id: "RF2".into(),
                    effective_date: "2023-11-22".into(),
                    amount_cents: 2_851,
                    reason: "PartialRefund".into(),
                    ..Default::default()
                }],
                ..Default::default()
            },
            ServicingDeposit {
                id: "D3".into(),
                effective_date: "2023-11-11".into(),
                amount_cents: 547_414,
                channel: "ACH".into(),
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let r1 = evaluate_servicing_loan(&f3_1116).unwrap();
    let c1 = certify_servicing_loan(&f3_1116).unwrap();
    assert_eq!(c1.status, "CERTIFIED", "F3-1116 cert: {:?}", c1.invariants);
    let sp1: i64 = r1.bills.iter().map(|b| b.scheduled_principal_cents).sum();
    let pp1: i64 = r1.bills.iter().map(|b| b.paid_principal_cents).sum();
    assert_eq!(sp1, 1_569_139);
    assert_eq!(pp1, 1_569_139);
    assert_eq!(pp1, r1.summary.total_paid_principal_cents);
    let d2_trace = r1.deposit_traces.iter().find(|t| t.deposit_id == "D2").unwrap();
    assert!(!d2_trace.bill_allocations.is_empty(), "D2 must spread onto due bills");
    for b in &r1.bills {
        assert_eq!(
            b.paid_principal_cents, b.scheduled_principal_cents,
            "bill #{} paid_principal != scheduled_principal",
            b.bill_no
        );
    }

    // 2. Open post-maturity two-payment loan: without refund, with $50 partial refund, with $200 full refund.
    let base_open = ServicingLoanInput {
        id: "POST-MAT-2-SMALL".into(),
        name: "Test".into(),
        start_date: "2025-01-01".into(),
        snapshot_date: "2025-08-01".into(),
        principal_cents: 100_000,
        annual_rate_bps: 1_200,
        term_months: 4,
        billing_model: BillingModel::Amortized,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::Actual365,
        rounding_mode: RoundingMode::RoundHalfUp,
        deposits: vec![
            ServicingDeposit {
                id: "P1".into(),
                effective_date: "2025-06-01".into(),
                amount_cents: 20_000,
                ..Default::default()
            },
            ServicingDeposit {
                id: "P2".into(),
                effective_date: "2025-07-01".into(),
                amount_cents: 20_000,
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let ro = evaluate_servicing_loan(&base_open).unwrap();
    assert_eq!(certify_servicing_loan(&base_open).unwrap().status, "CERTIFIED");
    let ro_pp: i64 = ro.bills.iter().map(|b| b.paid_principal_cents).sum();
    assert_eq!(ro_pp, ro.summary.total_paid_principal_cents);
    assert_eq!(ro.bills[0].status, "PAID");
    assert_eq!(ro.bills[0].remaining_due_cents, 0);
    assert_eq!(ro.highlights.days_past_due, 153); // 2025-03-01 -> 2025-08-01
    let last_b = ro.bills.last().unwrap();
    assert_eq!(
        last_b.total_due_cents,
        last_b.scheduled_interest_cents + last_b.scheduled_principal_cents
    );

    for rf_amt in [5_000i64, 20_000] {
        let mut with_rf = base_open.clone();
        with_rf.deposits[1].refunds.push(ServicingRefund {
            id: "R2".into(),
            effective_date: "2025-07-15".into(),
            amount_cents: rf_amt,
            reason: "Refund".into(),
            ..Default::default()
        });
        let rr = evaluate_servicing_loan(&with_rf).unwrap();
        let cr = certify_servicing_loan(&with_rf).unwrap();
        assert_eq!(cr.status, "CERTIFIED", "rf_amt={rf_amt}: {:?}", cr.invariants);
        let sp: i64 = rr.bills.iter().map(|b| b.scheduled_principal_cents).sum();
        let pp: i64 = rr.bills.iter().map(|b| b.paid_principal_cents).sum();
        let rem: i64 = rr.bills.iter().map(|b| b.remaining_due_cents).sum();
        assert_eq!(sp, 100_000, "rf_amt={rf_amt}");
        assert_eq!(pp, rr.summary.total_paid_principal_cents, "rf_amt={rf_amt}");
        assert!(
            rem >= rr.summary.remaining_principal_cents && rem <= rr.summary.payoff_quote_cents,
            "rf_amt={rf_amt}: rem={rem}, rem_prin={}, payoff={}",
            rr.summary.remaining_principal_cents,
            rr.summary.payoff_quote_cents
        );
    }

    // 3. Pre-maturity applyTo: ["PRINCIPAL"] refunded post-maturity must never inflate scheduled principal.
    let pre_po_rf = ServicingLoanInput {
        id: "PRE-PO-POST-RF".into(),
        name: "Test".into(),
        start_date: "2025-01-01".into(),
        snapshot_date: "2025-08-01".into(),
        principal_cents: 100_000,
        annual_rate_bps: 1_200,
        term_months: 4,
        billing_model: BillingModel::Amortized,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::Actual365,
        rounding_mode: RoundingMode::RoundHalfUp,
        deposits: vec![ServicingDeposit {
            id: "PP1".into(),
            effective_date: "2025-02-10".into(),
            amount_cents: 15_000,
            apply_to: vec!["PRINCIPAL".into()],
            refunds: vec![ServicingRefund {
                id: "RPP1".into(),
                effective_date: "2025-06-15".into(),
                amount_cents: 5_000,
                reason: "NSF".into(),
                ..Default::default()
            }],
            ..Default::default()
        }],
        ..Default::default()
    };
    let r_po = evaluate_servicing_loan(&pre_po_rf).unwrap();
    let c_po = certify_servicing_loan(&pre_po_rf).unwrap();
    assert_eq!(c_po.status, "CERTIFIED", "pre_po_rf: {:?}", c_po.invariants);
    let sp_po: i64 = r_po.bills.iter().map(|b| b.scheduled_principal_cents).sum();
    assert!(
        sp_po <= 100_000 && sp_po >= r_po.summary.remaining_principal_cents,
        "sp_po={sp_po}, rem_prin={}",
        r_po.summary.remaining_principal_cents
    );
    for b in &r_po.bills {
        assert_eq!(
            b.scheduled_interest_cents + b.scheduled_principal_cents,
            b.total_due_cents,
            "bill #{} parts must add up to total_due_cents",
            b.bill_no
        );
    }

    // 4. Reopened post-maturity loan (#250 style) + partial payment + partial refund of that partial payment.
    let reopened_part_rf = ServicingLoanInput {
        id: "REOPEN-PART-RF".into(),
        name: "Synthetic".into(),
        start_date: "2024-01-01".into(),
        snapshot_date: "2026-05-16".into(),
        annual_rate_pct: Some(15.0),
        principal_cents: 600_000,
        term_months: 24,
        billing_model: BillingModel::Amortized,
        convention: DayCountConvention::Actual365,
        allocation_strategy: AllocationStrategy::Fifo,
        rounding_mode: RoundingMode::RoundHalfUp,
        deposits: vec![
            ServicingDeposit {
                id: "P".into(),
                effective_date: "2026-02-15".into(),
                amount_cents: 950_000,
                refunds: vec![ServicingRefund {
                    id: "R0".into(),
                    effective_date: "2026-03-16".into(),
                    amount_cents: 340_655,
                    ..Default::default()
                }],
                ..Default::default()
            },
            ServicingDeposit {
                id: "P2".into(),
                effective_date: "2026-04-01".into(),
                amount_cents: 30_000,
                refunds: vec![ServicingRefund {
                    id: "R2".into(),
                    effective_date: "2026-04-20".into(),
                    amount_cents: 10_000,
                    ..Default::default()
                }],
                ..Default::default()
            },
        ],
        ..Default::default()
    };
    let r_re = evaluate_servicing_loan(&reopened_part_rf).unwrap();
    let c_re = certify_servicing_loan(&reopened_part_rf).unwrap();
    assert_eq!(c_re.status, "CERTIFIED", "reopened_part_rf: {:?}", c_re.invariants);
    let sp_re: i64 = r_re.bills.iter().map(|b| b.scheduled_principal_cents).sum();
    let pp_re: i64 = r_re.bills.iter().map(|b| b.paid_principal_cents).sum();
    let rem_re: i64 = r_re.bills.iter().map(|b| b.remaining_due_cents).sum();
    assert_eq!(pp_re, r_re.summary.total_paid_principal_cents);
    assert!(
        rem_re >= r_re.summary.remaining_principal_cents
            && rem_re <= r_re.summary.payoff_quote_cents,
        "rem_re={rem_re}, rem_prin={}, payoff={}",
        r_re.summary.remaining_principal_cents,
        r_re.summary.payoff_quote_cents
    );
    assert_eq!(sp_re, 600_000, "sp_re={sp_re} != 600_000");
}
