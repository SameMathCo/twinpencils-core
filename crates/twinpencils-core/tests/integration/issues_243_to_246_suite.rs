//! Comprehensive regression, edge-case, and tamper-killer suite for GitHub issues #243, #244, #245, #246
//! (plus #241 Comments 4 & 5 and ADR 0016 canonical `summary.maturityDate` / `ProofCertificateV1.closureChecked`).

use twinpencils_core::calendar::DayCountConvention;
use twinpencils_core::date::Ymd;
use twinpencils_core::dsi::DsiInterestRoundingRule;
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{
    evaluate_servicing_loan, AllocationStrategy, BillingModel, LateFeeCalcMode, PartialMonthRule,
    ServicingDeposit, ServicingLateFeeCalculation, ServicingLateFeeRule, ServicingLoanInput,
    ServicingPaymentOverride, ServicingRefund,
};

fn early_ending_loan(model: BillingModel, snapshot: &str) -> ServicingLoanInput {
    ServicingLoanInput {
        id: "EE243".into(),
        name: "EE243".into(),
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
        payment_overrides: (1..=12)
            .map(|p| ServicingPaymentOverride {
                period: p,
                payment_cents: 13_000,
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    }
}

const DUE_9: [&str; 9] = [
    "2027-02-01",
    "2027-03-01",
    "2027-04-01",
    "2027-05-01",
    "2027-06-01",
    "2027-07-01",
    "2027-08-01",
    "2027-09-01",
    "2027-10-01",
];

fn pay_listed_bills(input: &ServicingLoanInput) -> (i64, i64) {
    let r = evaluate_servicing_loan(input).unwrap();
    let sd = Ymd::parse(&input.snapshot_date).unwrap();
    let mut end = sd;
    let mut deposits = input.deposits.clone();
    for (i, b) in r.bills.iter().enumerate() {
        if b.remaining_due_cents > 0 {
            let bd = Ymd::parse(&b.due_date).unwrap();
            let pay_d = if bd < sd { sd } else { bd };
            if pay_d > end {
                end = pay_d;
            }
            deposits.push(ServicingDeposit {
                id: format!("LISTED{i}"),
                effective_date: pay_d.to_iso(),
                amount_cents: b.remaining_due_cents,
                ..Default::default()
            });
        }
    }
    let mut replay = input.clone();
    replay.snapshot_date = end.to_iso();
    replay.deposits = deposits;
    let e = evaluate_servicing_loan(&replay).unwrap();
    let extra = e.summary.unallocated_overpayment_cents - r.summary.unallocated_overpayment_cents;
    (e.summary.payoff_quote_cents, extra)
}

#[test]
fn issue_243_early_ending_leftover_billed_and_certified_all_models() {
    let mut deps_100: Vec<ServicingDeposit> = DUE_9
        .iter()
        .enumerate()
        .map(|(i, d)| ServicingDeposit {
            id: format!("P{i}"),
            effective_date: (*d).into(),
            amount_cents: 10_000,
            ..Default::default()
        })
        .collect();
    deps_100.push(ServicingDeposit {
        id: "TOPUP".into(),
        effective_date: "2027-11-20".into(),
        amount_cents: 14_541,
        ..Default::default()
    });

    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        for seen in ["2027-11-25", "2027-12-15", "2028-01-15"] {
            let mut l = early_ending_loan(model, seen);
            l.deposits = deps_100.clone();
            let r = evaluate_servicing_loan(&l).unwrap();
            assert_eq!(r.summary.maturity_date.as_deref(), Some("2028-01-01"));
            let billed: i64 = r.bills.iter().map(|b| b.remaining_due_cents).sum();
            assert!(
                billed >= r.summary.payoff_quote_cents,
                "{model:?} {seen}: billed {billed} < payoff {}",
                r.summary.payoff_quote_cents
            );
            let next_due = r
                .bills
                .iter()
                .find(|b| b.due_date.as_str() >= seen && b.remaining_due_cents > 0)
                .map(|b| b.due_date.as_str());
            assert_eq!(r.summary.next_upcoming_due_date.as_deref(), next_due);
            let cert = certify_servicing_loan(&l).unwrap();
            assert_eq!(cert.status, "CERTIFIED", "{model:?} {seen}: {:?}", cert.invariants);
            assert_eq!(cert.invariants.len(), 7);
            assert!(cert.closure_checked);
        }
    }
}

#[test]
fn issue_243_comment_mob_early_window_and_dsi_wbp_close_exactly() {
    for conv in [DayCountConvention::Thirty360, DayCountConvention::Actual365] {
        let mut l = early_ending_loan(BillingModel::MonthlyOnBalance, "2027-11-25");
        l.convention = conv;
        l.deposits = DUE_9
            .iter()
            .enumerate()
            .map(|(i, d)| ServicingDeposit {
                id: format!("P{i}"),
                effective_date: (*d).into(),
                amount_cents: 10_000,
                ..Default::default()
            })
            .collect();
        l.deposits.push(ServicingDeposit {
            id: "T".into(),
            effective_date: "2027-11-20".into(),
            amount_cents: 15_683,
            ..Default::default()
        });
        assert_eq!(pay_listed_bills(&l), (0, 0), "MOB {conv:?}");
        let cert = certify_servicing_loan(&l).unwrap();
        assert_eq!(cert.status, "CERTIFIED");
        assert!(cert.closure_checked);
    }

    let base_dsi = ServicingLoanInput {
        id: "WBP243".into(),
        name: "WBP243".into(),
        start_date: "2024-12-09".into(),
        first_due_date: Some("2025-01-09".into()),
        snapshot_date: "2024-12-09".into(),
        principal_cents: 600_000,
        annual_rate_pct: Some(9.99),
        term_months: 25,
        billing_model: BillingModel::DailySimpleInterest,
        convention: DayCountConvention::Actual365,
        rounding_mode: RoundingMode::RoundHalfUp,
        allocation_strategy: AllocationStrategy::Fifo,
        interest_rounding_rule: DsiInterestRoundingRule::WithinBillingPeriod,
        payment_overrides: (1..=25)
            .map(|p| ServicingPaymentOverride {
                period: p,
                payment_cents: 27_801,
                ..Default::default()
            })
            .collect(),
        ..Default::default()
    };
    let sched_bills: Vec<_> = evaluate_servicing_loan(&base_dsi)
        .unwrap()
        .bills
        .into_iter()
        .filter(|b| b.total_due_cents > 0)
        .collect();
    let deps: Vec<ServicingDeposit> = sched_bills[..sched_bills.len() - 2]
        .iter()
        .enumerate()
        .map(|(i, b)| ServicingDeposit {
            id: format!("P{i}"),
            effective_date: b.due_date.clone(),
            amount_cents: b.total_due_cents,
            ..Default::default()
        })
        .collect();

    for seen in ["2026-12-10", "2026-12-29", "2027-01-07"] {
        let mut l = base_dsi.clone();
        l.snapshot_date = seen.into();
        l.deposits = deps.clone();
        assert_eq!(pay_listed_bills(&l), (0, 0), "DSI WBP {seen}");
        let cert = certify_servicing_loan(&l).unwrap();
        assert_eq!(cert.status, "CERTIFIED", "DSI WBP {seen}: {:?}", cert.invariants);
        assert!(cert.closure_checked);
    }
}

#[test]
fn issue_244_post_maturity_refund_above_extra_smooth_dpd_and_bill_sum() {
    let cases = [
        (
            "A",
            158_658i64,
            vec![ServicingDeposit {
                id: "PAY".into(),
                effective_date: "2026-02-15".into(),
                amount_cents: 950_000,
                ..Default::default()
            }],
        ),
        (
            "B",
            158_794i64,
            vec![
                ServicingDeposit {
                    id: "PO".into(),
                    effective_date: "2024-06-15".into(),
                    amount_cents: 200_000,
                    apply_to: vec!["PRINCIPAL".into()],
                    ..Default::default()
                },
                ServicingDeposit {
                    id: "PAY".into(),
                    effective_date: "2026-02-15".into(),
                    amount_cents: 700_000,
                    ..Default::default()
                },
            ],
        ),
    ];

    for (label, extra, base_deps) in cases {
        let mut deps = base_deps;
        deps.last_mut().unwrap().refunds.push(ServicingRefund {
            id: "R".into(),
            effective_date: "2026-03-16".into(),
            amount_cents: extra + 20,
            ..Default::default()
        });
        let rf_date = Ymd::parse("2026-03-16").unwrap();
        for off in [0i64, 60, 106, 137] {
            let snap = rf_date.add_days(off);
            let l = ServicingLoanInput {
                id: format!("L244{label}"),
                name: format!("L244{label}"),
                start_date: "2024-01-01".into(),
                first_due_date: Some("2024-02-01".into()),
                snapshot_date: snap.to_iso(),
                principal_cents: 600_000,
                annual_rate_pct: Some(15.0),
                term_months: 24,
                billing_model: BillingModel::DailySimpleInterest,
                convention: DayCountConvention::Actual365,
                rounding_mode: RoundingMode::RoundHalfUp,
                allocation_strategy: AllocationStrategy::Fifo,
                deposits: deps.clone(),
                ..Default::default()
            };
            let r = evaluate_servicing_loan(&l).unwrap();
            assert_eq!(r.highlights.days_past_due, off, "{label} +{off}d");
            for b in &r.bills {
                assert_eq!(
                    b.total_due_cents - b.total_paid_cents,
                    b.remaining_due_cents,
                    "{label} +{off}d bill {}",
                    b.bill_no
                );
            }
            let cert = certify_servicing_loan(&l).unwrap();
            assert_eq!(cert.status, "CERTIFIED", "{label} +{off}d: {:?}", cert.invariants);
            assert!(cert.closure_checked);
        }
    }
}

#[test]
fn issue_245_canonical_maturity_matured_balance_continuity_and_rule_l1_base() {
    let deps_100: Vec<ServicingDeposit> = DUE_9
        .iter()
        .enumerate()
        .map(|(i, d)| ServicingDeposit {
            id: format!("P{i}"),
            effective_date: (*d).into(),
            amount_cents: 10_000,
            ..Default::default()
        })
        .collect();

    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        for seen in ["2027-10-02", "2027-12-31", "2028-01-01", "2028-01-02", "2028-01-15"] {
            let mut l = early_ending_loan(model, seen);
            l.deposits = deps_100.clone();
            let r = evaluate_servicing_loan(&l).unwrap();
            assert_eq!(r.summary.maturity_date.as_deref(), Some("2028-01-01"));
            let expected_mat = if seen > "2028-01-01" {
                r.summary.payoff_quote_cents
            } else {
                0
            };
            assert_eq!(r.highlights.matured_balance_cents, expected_mat, "{model:?} {seen}");
            let cert = certify_servicing_loan(&l).unwrap();
            assert_eq!(cert.status, "CERTIFIED", "{model:?} {seen}: {:?}", cert.invariants);
            assert!(cert.closure_checked);
        }
    }

    // Rule L-1 (90%) on early-ending schedule: smooth DPD and exact post-maturity handoff.
    for (model, oct_amt) in [
        (BillingModel::MonthlyOnBalance, 540i64),
        (BillingModel::DailySimpleInterest, 500i64),
    ] {
        let mut deps: Vec<ServicingDeposit> = DUE_9[..8]
            .iter()
            .enumerate()
            .map(|(i, d)| ServicingDeposit {
                id: format!("P{i}"),
                effective_date: (*d).into(),
                amount_cents: 13_000,
                ..Default::default()
            })
            .collect();
        deps.push(ServicingDeposit {
            id: "P8".into(),
            effective_date: "2027-10-01".into(),
            amount_cents: oct_amt,
            ..Default::default()
        });
        let mut l = early_ending_loan(model, "2028-01-15");
        l.delinquency_threshold_pct_bps = Some(9000);
        l.deposits = deps.clone();
        let h = evaluate_servicing_loan(&l).unwrap();

        let mut after_l = early_ending_loan(model, "2028-03-01");
        after_l.start_date = "2028-01-15".into();
        after_l.first_due_date = None;
        after_l.delinquency_threshold_pct_bps = Some(9000);
        after_l.opening = Some(h.closing_snapshot);
        let after = evaluate_servicing_loan(&after_l).unwrap();

        let mut straight_l = early_ending_loan(model, "2028-03-01");
        straight_l.delinquency_threshold_pct_bps = Some(9000);
        straight_l.deposits = deps;
        let straight = evaluate_servicing_loan(&straight_l).unwrap();

        assert_eq!(after.highlights.days_past_due, straight.highlights.days_past_due, "{model:?}");
    }
}

#[test]
fn issue_246_zero_tolerance_dpd_late_fee_and_handoff() {
    let paid_8: Vec<ServicingDeposit> = DUE_9[..8]
        .iter()
        .enumerate()
        .map(|(i, d)| ServicingDeposit {
            id: format!("P{i}"),
            effective_date: (*d).into(),
            amount_cents: 13_000,
            ..Default::default()
        })
        .collect();

    for model in [BillingModel::DailySimpleInterest, BillingModel::MonthlyOnBalance] {
        let mut l = early_ending_loan(model, "2028-01-15");
        l.deposits = paid_8.clone();
        l.late_fee_rule = Some(ServicingLateFeeRule {
            grace_days: 10,
            calculation: ServicingLateFeeCalculation {
                mode: LateFeeCalcMode::FlatCents,
                flat_cents: Some(1_500),
                ..Default::default()
            },
            apply_to_loan: false,
            anti_pyramiding: true,
            assess_while_suspended: false,
            assess_on_skipped: false,
            extend_grace_to_business_day: false,
            holiday_calendar: None,
            custom_holidays: Vec::new(),
            max_occurrences_per_period: 1,
        });
        let r = evaluate_servicing_loan(&l).unwrap();
        let last = r.bills.last().unwrap();
        assert_eq!(last.due_date, "2028-01-01");
        assert_eq!(last.status, "PAST_DUE");
        assert_eq!(last.days_past_due, 14);
        assert_eq!(r.summary.total_past_due_cents, r.summary.payoff_quote_cents);
        let fee = r.late_fees.iter().find(|f| f.due_date == "2028-01-01").unwrap();
        assert_eq!(fee.expected_fee_cents, 1_500);
        let cert = certify_servicing_loan(&l).unwrap();
        assert_eq!(cert.status, "CERTIFIED");
        assert!(cert.closure_checked);

        // Tamper killer: mutating zero-tolerance past-due bill DPD to 0 must fail verifier.
        let mut tampered_dpd = r.clone();
        tampered_dpd.bills.last_mut().unwrap().days_past_due = 0;
        tampered_dpd.highlights.days_past_due = 0;
        assert_eq!(
            verify_servicing_report_invariants(&l, &tampered_dpd).unwrap().status,
            "INVARIANT_FAILED"
        );

        // Tamper killer: mutating summary.maturity_date must fail verifier.
        let mut tampered_mat = r.clone();
        tampered_mat.summary.maturity_date = Some("2027-10-01".into());
        assert_eq!(
            verify_servicing_report_invariants(&l, &tampered_mat).unwrap().status,
            "INVARIANT_FAILED"
        );

        // Tamper killer: reducing last bill remaining_due_cents by 1¢ must fail verifier.
        let mut tampered_rem = r;
        let last_mut = tampered_rem.bills.last_mut().unwrap();
        last_mut.remaining_due_cents = last_mut.remaining_due_cents.saturating_sub(1);
        assert_eq!(
            verify_servicing_report_invariants(&l, &tampered_rem).unwrap().status,
            "INVARIANT_FAILED"
        );
    }

    // Handoff tolerance just below Oct 1 unpaid bill must keep delinquency_satisfied != true.
    for (model, tol, handover) in [
        (BillingModel::DailySimpleInterest, 530i64, "2027-12-15"),
        (BillingModel::DailySimpleInterest, 540i64, "2027-11-15"),
        (BillingModel::MonthlyOnBalance, 577i64, "2027-12-15"),
    ] {
        let mut l = early_ending_loan(model, handover);
        l.delinquency_threshold_cents = tol;
        l.deposits = paid_8.clone();
        let h = evaluate_servicing_loan(&l).unwrap();
        let oct = h
            .closing_snapshot
            .unpaid_bills
            .iter()
            .find(|u| u.due_date == "2027-10-01")
            .unwrap();
        assert_ne!(oct.delinquency_satisfied, Some(true), "{model:?} tol={tol} {handover}");
    }
}

#[test]
fn issue_241_comment_4_mob_whole_vs_by_days_near_payoff_boundary() {
    let base = |pm: PartialMonthRule, amt: i64| ServicingLoanInput {
        id: "C4".into(),
        name: "C4".into(),
        start_date: "2027-01-01".into(),
        first_due_date: Some("2027-02-01".into()),
        snapshot_date: "2027-03-01".into(),
        principal_cents: 1_000_000,
        annual_rate_pct: Some(12.0),
        term_months: 12,
        billing_model: BillingModel::MonthlyOnBalance,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfUp,
        partial_months: pm,
        deposits: vec![
            ServicingDeposit {
                id: "P1".into(),
                effective_date: "2027-02-01".into(),
                amount_cents: 10_000,
                apply_to: vec!["INTEREST".into()],
                ..Default::default()
            },
            ServicingDeposit {
                id: "MID".into(),
                effective_date: "2027-02-11".into(),
                amount_cents: amt,
                ..Default::default()
            },
        ],
        ..Default::default()
    };

    let whole_clear = evaluate_servicing_loan(&base(PartialMonthRule::Whole, 1_000_000)).unwrap();
    let whole_short = evaluate_servicing_loan(&base(PartialMonthRule::Whole, 999_999)).unwrap();
    let by_days_clear =
        evaluate_servicing_loan(&base(PartialMonthRule::ByDays, 1_000_000)).unwrap();
    let by_days_short =
        evaluate_servicing_loan(&base(PartialMonthRule::ByDays, 999_999)).unwrap();
    // Under WHOLE (Option 1, ADR 0010), $10,000.00 clears principal -> triggers near-payoff ($33.33 stub
    // -> $33.33 principal, $33.66 payoff on 2027-03-01), whereas $9,999.99 (1¢ short) lowers the whole
    // month's interest base to $0.01 -> $0.00 interest, $0.01 payoff on 2027-03-01.
    assert_eq!(
        (
            whole_clear.summary.remaining_principal_cents,
            whole_clear.summary.payoff_quote_cents,
            whole_clear.summary.total_paid_interest_cents,
        ),
        (3_333, 3_366, 13_333)
    );
    assert_eq!(
        (
            whole_short.summary.remaining_principal_cents,
            whole_short.summary.payoff_quote_cents,
            whole_short.summary.total_paid_interest_cents,
        ),
        (1, 1, 10_000)
    );
    // Under BY_DAYS, both preserve the 10-day accrued interest ($33.33) rather than dropping to $0.00.
    assert_eq!(
        (
            by_days_clear.summary.remaining_principal_cents,
            by_days_clear.summary.payoff_quote_cents,
            by_days_clear.summary.total_paid_interest_cents,
        ),
        (3_333, 3_355, 13_333)
    );
    assert_eq!(
        (
            by_days_short.summary.remaining_principal_cents,
            by_days_short.summary.payoff_quote_cents,
            by_days_short.summary.total_paid_interest_cents,
        ),
        (1, 3_334, 10_000)
    );
}

#[test]
fn sweep_f3_2441_io_overpaid_credit_post_maturity_not_double_subtracted() {
    use twinpencils_core::servicing::{PaymentFrequency, ServicingChange};
    let loan = ServicingLoanInput {
        id: "F3-2441".into(),
        name: "F3-2441".into(),
        start_date: "2023-03-04".into(),
        snapshot_date: "2023-08-30".into(),
        principal_cents: 682_760,
        annual_rate_bps: 1_629,
        term_months: 11,
        billing_model: BillingModel::Amortized,
        allocation_strategy: AllocationStrategy::CustomOrder,
        custom_waterfall: vec!["FEES".into(), "INTEREST".into(), "PRINCIPAL".into()],
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundToOdd,
        payment_frequency: PaymentFrequency::Weekly,
        interest_only_periods: 2,
        skipped_periods: vec![2],
        deposits: vec![
            ServicingDeposit {
                id: "D0".into(),
                effective_date: "2023-09-08".into(),
                amount_cents: 123_727,
                channel: "ACH".into(),
                active: true,
                ..Default::default()
            },
            ServicingDeposit {
                id: "D1".into(),
                effective_date: "2023-08-23".into(),
                amount_cents: 155_364,
                channel: "ACH".into(),
                active: true,
                ..Default::default()
            },
            ServicingDeposit {
                id: "D2".into(),
                effective_date: "2023-03-07".into(),
                amount_cents: 87_292,
                channel: "ACH".into(),
                active: true,
                ..Default::default()
            },
        ],
        changes: Vec::<ServicingChange>::new(),
        ..Default::default()
    };
    let rep = evaluate_servicing_loan(&loan).unwrap();
    let sum_open: i64 = rep.bills.iter().map(|b| b.remaining_due_cents).sum();
    assert!(
        sum_open >= rep.summary.remaining_principal_cents,
        "sum_open ({sum_open}) < remaining_principal_cents ({})",
        rep.summary.remaining_principal_cents
    );
    let cert = certify_servicing_loan(&loan).unwrap();
    assert_eq!(cert.status, "CERTIFIED", "{:?}", cert.invariants);
    assert!(cert.closure_checked);
}
