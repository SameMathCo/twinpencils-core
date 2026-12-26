//! Comprehensive Regression & Feature Conformance Suite for GitHub Issues #23–#40 (v0.2.0).

use std::collections::HashMap;
use twinpencils_core::calendar::{
    try_interest_cents_exact, year_fraction_icma, DayCountConvention,
};
use twinpencils_core::date::Ymd;
use twinpencils_core::dsi::{
    replay_dsi_loan, DsiInput, DsiInterestRoundingRule, DsiRateSegment, DsiReceipt,
};
use twinpencils_core::formal_proofs::certify_servicing_loan;
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{
    evaluate_servicing_loan, evaluate_servicing_portfolio, generate_payoff_schedule,
    AllocationStrategy, BillingModel, DatedFeeKind, DepositExcessPolicy, EarlyInstallmentRule,
    RateChangePaymentRule, ServicingBalanceMod, ServicingChange, ServicingDatedFee,
    ServicingDeposit, ServicingDueDateOverride, ServicingFeeItem, ServicingLoanInput,
    ServicingPaymentOverride, TermChangePaymentRule,
};
use twinpencils_core::verify::{
    explain_loan_differences, explain_portfolio_differences, verify_loan, verify_portfolio, Loan,
    LoanCase, LoanPayment, Posting,
};

#[test]
fn issue_23_interest_exceeding_payment_never_overbills_and_ontime_never_past_due() {
    // $10,000 at 36% ($300/mo interest) with $200/mo agreed payments for 3 months -> bills capped at $200,
    // unpaid $100/mo interest carried forward without compounding; on-time borrower shows $0 past due!
    let loan = ServicingLoanInput {
        id: "ISS23-1".into(),
        start_date: "2026-01-01".into(),
        snapshot_date: "2026-04-05".into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 3600,
        term_months: 12,
        billing_model: BillingModel::Amortized,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfEven,
        payment_overrides: vec![
            ServicingPaymentOverride { period: 1, payment_cents: 20_000, reason: "Hardship".into(), ..Default::default() },
            ServicingPaymentOverride { period: 2, payment_cents: 20_000, reason: "Hardship".into(), ..Default::default() },
            ServicingPaymentOverride { period: 3, payment_cents: 20_000, reason: "Hardship".into(), ..Default::default() },
        ],
        deposits: vec![
            ServicingDeposit { id: "D1".into(), effective_date: "2026-02-01".into(), amount_cents: 20_000, ..Default::default() },
            ServicingDeposit { id: "D2".into(), effective_date: "2026-03-01".into(), amount_cents: 20_000, ..Default::default() },
            ServicingDeposit { id: "D3".into(), effective_date: "2026-04-01".into(), amount_cents: 20_000, ..Default::default() },
        ],
        ..Default::default()
    };
    let rep = evaluate_servicing_loan(&loan).unwrap();
    for (idx, bill) in rep.bills.iter().enumerate().take(3) {
        assert_eq!(bill.total_due_cents, 20_000, "Bill #{} over-billed", idx + 1);
        assert_eq!(bill.scheduled_interest_cents, 20_000);
        assert_eq!(bill.scheduled_principal_cents, 0);
        assert_eq!(bill.status, "PAID");
    }
    assert_eq!(rep.summary.total_past_due_cents, 0);
    assert_eq!(rep.highlights.days_past_due, 0);
    assert!(!rep.highlights.is_past_due);
    // Deferred interest ($300 carried across 3 months) + 4 days stub interest MUST be in payoff!
    assert!(rep.summary.accrued_interest_to_snapshot_cents >= 30_000);
    assert_eq!(certify_servicing_loan(&loan).unwrap().status, "CERTIFIED");
}

#[test]
fn issue_24_real_due_dates_level_payment_solver_and_contract_payment_cents() {
    // 1. $10,000 at 12% for 12m on ACTUAL_365 from 2026-01-15 -> real-date solver yields exact level payment
    //    that amortizes cleanly without a large residual last-bill jump!
    let auto = ServicingLoanInput {
        id: "ISS24-AUTO".into(),
        start_date: "2026-01-15".into(),
        snapshot_date: "2026-02-15".into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1200,
        term_months: 12,
        billing_model: BillingModel::Amortized,
        convention: DayCountConvention::Actual365,
        rounding_mode: RoundingMode::RoundHalfUp,
        ..Default::default()
    };
    let rep_auto = evaluate_servicing_loan(&auto).unwrap();
    let reg = rep_auto.summary.regular_payment_cents;
    let last_pmt = rep_auto.bills.last().unwrap().total_due_cents;
    // Regular payment on ACTUAL_365 is $888.45 (not 30/360's $888.49) and final bill is within a few cents of reg
    assert!((last_pmt - reg).abs() <= 15, "last bill {} too far from level payment {}", last_pmt, reg);
    assert_eq!(rep_auto.bills.last().unwrap().closing_balance_cents, 0);

    // 2. Long first period (2026-01-10 -> 2026-02-15, 36 days) solved automatically
    let first_due = Ymd::new(2026, 2, 15).unwrap();
    let mut long_first = auto.clone();
    long_first.start_date = "2026-01-10".into();
    long_first.due_date_overrides = (0..12)
        .map(|k| ServicingDueDateOverride {
            period: k + 1,
            due_date: first_due.add_months(k as i32, Some(15)).to_iso(),
            reason: "15th due".into(),
        })
        .collect();
    let rep_lf = evaluate_servicing_loan(&long_first).unwrap();
    let reg_lf = rep_lf.summary.regular_payment_cents;
    let last_lf = rep_lf.bills.last().unwrap().total_due_cents;
    assert!(reg_lf > reg, "Long first period must increase solved level payment");
    assert!((last_lf - reg_lf).abs() <= 15, "Long first period last bill {} vs reg {}", last_lf, reg_lf);

    // 3. Explicit contractPaymentCents honored directly
    let mut explicit = auto.clone();
    explicit.contract_payment_cents = Some(90_000);
    let rep_exp = evaluate_servicing_loan(&explicit).unwrap();
    assert_eq!(rep_exp.summary.regular_payment_cents, 90_000);
    assert_eq!(rep_exp.bills[0].total_due_cents, 90_000);
}

#[test]
fn issue_25_verify_loan_and_portfolio_daily_interest_zero_payments_tolerance_and_error_isolation() {
    // Exact vector from Issue #25: $20,000 @ 24% from 2026-01-10, P1 on 2026-02-10 (31d / 365 = $407.67)
    let mut rep_a = HashMap::new();
    rep_a.insert("P1".into(), Posting { interest: 407.67, fees: 0.0, principal: 167.69, balance: 19832.31 });
    let paid = LoanCase {
        loan: Loan {
            id: "A".into(),
            loan_amount: 20000.0,
            annual_interest_rate: 0.24,
            term: 60,
            start_date: "2026-01-10".into(),
            payments: vec![LoanPayment { id: "P1".into(), date: "2026-02-10".into(), amount: 575.36, principal_only: false }],
            billing_model: Some(BillingModel::DailySimpleInterest),
            convention: Some(DayCountConvention::Actual365),
            rounding_mode: Some(RoundingMode::RoundHalfEven),
            ..Default::default()
        },
        reported: rep_a,
        seed: None,
    };
    let vl_a = verify_loan(&paid, "2026-06-20").unwrap();
    assert!(vl_a.first_difference.is_none());
    assert_eq!(vl_a.ending_balance_delta, 0.0);
    assert!(vl_a.core_version.starts_with("twinpencils-core "));

    // Fresh 0-payment loan succeeds without throwing!
    let fresh = LoanCase {
        loan: Loan {
            id: "B".into(),
            loan_amount: 20000.0,
            annual_interest_rate: 0.24,
            term: 60,
            start_date: "2026-06-10".into(),
            payments: vec![],
            billing_model: Some(BillingModel::DailySimpleInterest),
            ..Default::default()
        },
        reported: HashMap::new(),
        seed: None,
    };
    let vl_b = verify_loan(&fresh, "2026-06-20").unwrap();
    assert!(vl_b.first_difference.is_none());
    assert_eq!(vl_b.ending_balance.expected, 20000.0);

    // Tolerance in cents suppresses 1¢ rounding noise
    let mut rep_tol = HashMap::new();
    rep_tol.insert("P1".into(), Posting { interest: 407.68, fees: 0.0, principal: 167.68, balance: 19832.32 });
    let mut tol_case = paid.clone();
    tol_case.loan.id = "C_TOL".into();
    tol_case.loan.tolerance_cents = Some(1);
    tol_case.reported = rep_tol;
    assert!(verify_loan(&tol_case, "2026-06-20").unwrap().first_difference.is_none());

    // Bad loan isolated into `report.errors` while good loans still succeed!
    let bad = LoanCase {
        loan: Loan {
            id: "BAD_LOAN".into(),
            loan_amount: -500.0,
            annual_interest_rate: 0.12,
            term: 12,
            start_date: "2026-01-01".into(),
            payments: vec![],
            ..Default::default()
        },
        reported: HashMap::new(),
        seed: None,
    };
    let port = verify_portfolio(&[paid, fresh, tol_case, bad], "2026-06-20").unwrap();
    assert_eq!(port.checked, 4);
    assert_eq!(port.matched, 3);
    assert_eq!(port.flagged, 0);
    assert_eq!(port.results.len(), 3);
    assert_eq!(port.errors.len(), 1);
    assert_eq!(port.errors[0].loan_id, "BAD_LOAN");
    assert_eq!(port.largest_difference, 0.01);
}

#[test]
fn issue_26_dsi_within_billing_period_rounding_and_principal_only_exact_table() {
    // Exact 6-row test vector from Issue #26: $10,000 @ 17.99%, 2026-01-15, due 15th, ACTUAL_365, ROUND_HALF_UP
    let payments = vec![
        DsiReceipt { id: "P1".into(), date: "2026-02-12".into(), amount_cents: 36_138, principal_only: false },
        DsiReceipt { id: "P2".into(), date: "2026-03-18".into(), amount_cents: 36_138, principal_only: false },
        DsiReceipt { id: "P3".into(), date: "2026-03-25".into(), amount_cents: 50_000, principal_only: true },
        DsiReceipt { id: "P4".into(), date: "2026-04-15".into(), amount_cents: 36_138, principal_only: false },
        DsiReceipt { id: "P5".into(), date: "2026-05-20".into(), amount_cents: 36_138, principal_only: false },
        DsiReceipt { id: "P6".into(), date: "2026-06-12".into(), amount_cents: 36_138, principal_only: false },
    ];

    let within = replay_dsi_loan(&DsiInput {
        start_date: "2026-01-15".into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1799,
        convention: DayCountConvention::Actual365,
        rounding_mode: RoundingMode::RoundHalfUp,
        interest_rounding_rule: DsiInterestRoundingRule::WithinBillingPeriod,
        due_day: Some(15),
        payments: payments.clone(),
        as_of: Some("2026-06-12".into()),
        ..Default::default()
    })
    .unwrap();

    let expected_within = [
        ("2026-02-12", 13_801, 22_337, 977_663),
        ("2026-03-18", 16_383, 19_755, 957_908),
        ("2026-03-25", 0, 50_000, 907_908),
        ("2026-04-15", 12_702, 23_436, 884_472),
        ("2026-05-20", 15_258, 20_880, 863_592),
        ("2026-06-12", 9_789, 26_349, 837_243),
    ];
    for (step, &(d, ei, ep, eb)) in within.steps.iter().zip(expected_within.iter()) {
        assert_eq!(step.date, d);
        assert_eq!(step.applied_interest_cents, ei, "WITHIN_BILLING_PERIOD {} interest mismatch", d);
        assert_eq!(step.applied_principal_cents, ep, "WITHIN_BILLING_PERIOD {} principal mismatch", d);
        assert_eq!(step.closing_principal_cents, eb, "WITHIN_BILLING_PERIOD {} balance mismatch", d);
    }

    // Per-payment rounding changes ONLY the last row: $97.90, $263.48, $8,372.44!
    let per_pmt = replay_dsi_loan(&DsiInput {
        start_date: "2026-01-15".into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1799,
        convention: DayCountConvention::Actual365,
        rounding_mode: RoundingMode::RoundHalfUp,
        interest_rounding_rule: DsiInterestRoundingRule::PerPayment,
        due_day: Some(15),
        payments,
        as_of: Some("2026-06-12".into()),
        ..Default::default()
    })
    .unwrap();
    let last = per_pmt.steps.last().unwrap();
    assert_eq!(last.applied_interest_cents, 9_790);
    assert_eq!(last.applied_principal_cents, 26_348);
    assert_eq!(last.closing_principal_cents, 837_244);
}

#[test]
fn issue_29_30_31_32_33_servicing_bugs_all_resolved() {
    // #29: convertExcessToPrincipal works on BOTH DSI and Amortized — extra payment does NOT satisfy next month's bill!
    for model in [BillingModel::DailySimpleInterest, BillingModel::Amortized] {
        let loan = ServicingLoanInput {
            id: format!("ISS29-{:?}", model),
            start_date: "2026-01-01".into(),
            snapshot_date: "2026-03-15".into(),
            principal_cents: 1_000_000,
            annual_rate_bps: 1200,
            term_months: 12,
            billing_model: model,
            convention: DayCountConvention::Thirty360,
            convert_excess_to_principal: true,
            deposits: vec![ServicingDeposit {
                id: "D1".into(),
                effective_date: "2026-02-01".into(),
                amount_cents: 250_000, // Pays Bill 1 ($888.49) + extra directly to principal
                ..Default::default()
            }],
            ..Default::default()
        };
        let rep = evaluate_servicing_loan(&loan).unwrap();
        assert_eq!(rep.bills[0].status, "PAID");
        assert_eq!(rep.bills[1].status, "PAST_DUE", "{:?}: Bill 2 missed after extra payment must be PAST_DUE", model);
        assert!(rep.summary.total_past_due_cents > 0);
        assert_eq!(rep.summary.bills_paid, 1);
        assert_eq!(rep.summary.last_satisfied_bill_no, Some(1));
        assert_eq!(certify_servicing_loan(&loan).unwrap().status, "CERTIFIED");

        // Per-deposit override `excessTo: NEXT_BILLS` advances next bill instead!
        let mut advance = loan.clone();
        advance.deposits[0].excess_to = Some(DepositExcessPolicy::NextBills);
        let rep_adv = evaluate_servicing_loan(&advance).unwrap();
        assert_eq!(rep_adv.bills[1].status, "PAID");
        assert_eq!(rep_adv.summary.total_past_due_cents, 0);
    }

    // #30: Amortized early payoff quote stays $0 on later snapshot dates & overpayment stays constant!
    let early = ServicingLoanInput {
        id: "ISS30".into(),
        start_date: "2026-01-01".into(),
        snapshot_date: "2026-02-01".into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1200,
        term_months: 12,
        billing_model: BillingModel::Amortized,
        convention: DayCountConvention::Thirty360,
        deposits: vec![ServicingDeposit {
            id: "PAYOFF".into(),
            effective_date: "2026-02-01".into(),
            amount_cents: 1_015_000, // $10,100 payoff + $50 overpayment
            ..Default::default()
        }],
        ..Default::default()
    };
    let r_feb = evaluate_servicing_loan(&early).unwrap();
    let mut r_dec_in = early.clone();
    r_dec_in.snapshot_date = "2026-12-31".into();
    let r_dec = evaluate_servicing_loan(&r_dec_in).unwrap();
    assert_eq!(r_feb.summary.payoff_quote_cents, 0);
    assert_eq!(r_dec.summary.payoff_quote_cents, 0);
    assert_eq!(r_feb.summary.unallocated_overpayment_cents, 5_000);
    assert_eq!(r_dec.summary.unallocated_overpayment_cents, 5_000);
    assert_eq!(r_dec.highlights.paid_off_date.as_deref(), Some("2026-02-01"));

    // #31: LIFO, EQUAL_DISTRIBUTION, and loanPrincipalBeforeCents are invariant across report dates!
    for strat in [AllocationStrategy::Lifo, AllocationStrategy::EqualDistribution, AllocationStrategy::Fifo] {
        let mut s1 = ServicingLoanInput {
            id: format!("ISS31-{:?}", strat),
            start_date: "2026-01-01".into(),
            snapshot_date: "2026-03-05".into(),
            principal_cents: 1_000_000,
            annual_rate_bps: 1200,
            term_months: 12,
            billing_model: BillingModel::Amortized,
            allocation_strategy: strat,
            convention: DayCountConvention::Thirty360,
            balance_modifications: vec![ServicingBalanceMod {
                id: "BM-LATE".into(),
                effective_date: "2026-05-01".into(),
                amount_cents: -100_000,
                reason: "Later curtailment".into(),
                ..Default::default()
            }],
            deposits: vec![ServicingDeposit {
                id: "D1".into(),
                effective_date: "2026-03-05".into(),
                amount_cents: 50_000,
                ..Default::default()
            }],
            ..Default::default()
        };
        let rep_mar = evaluate_servicing_loan(&s1).unwrap();
        s1.snapshot_date = "2026-06-15".into();
        let rep_jun = evaluate_servicing_loan(&s1).unwrap();
        assert_eq!(rep_mar.deposit_traces[0].allocated_interest_cents, rep_jun.deposit_traces[0].allocated_interest_cents);
        assert_eq!(rep_mar.deposit_traces[0].allocated_principal_cents, rep_jun.deposit_traces[0].allocated_principal_cents);
        assert_eq!(rep_mar.deposit_traces[0].loan_principal_before_cents, rep_jun.deposit_traces[0].loan_principal_before_cents);
    }

    // #32 & #33: Dated fees with effectiveDate & waivedDate; unpaid fees do NOT trigger installment delinquency
    let mut fee_loan = ServicingLoanInput {
        id: "ISS32-33".into(),
        start_date: "2026-01-01".into(),
        snapshot_date: "2026-02-05".into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1200,
        term_months: 12,
        billing_model: BillingModel::Amortized,
        convention: DayCountConvention::Thirty360,
        per_term_fees: vec![ServicingFeeItem { period: 1, fee_cents: 1_500, label: "Legacy fee".into(), ..Default::default() }],
        fees: vec![ServicingDatedFee {
            id: "F-LATE".into(),
            effective_date: "2026-02-10".into(),
            amount_cents: 2_500,
            kind: DatedFeeKind::Late,
            label: "Dated late fee".into(),
            waived_date: Some("2026-02-20".into()),
            entered_date: None,
            waive_entered_date: None,
            bill_due_date: None,
        }],
        deposits: vec![ServicingDeposit {
            id: "D1".into(),
            effective_date: "2026-02-01".into(),
            amount_cents: 88_849, // Exact regular payment
            ..Default::default()
        }],
        ..Default::default()
    };
    let r_before = evaluate_servicing_loan(&fee_loan).unwrap();
    assert_eq!(r_before.summary.total_past_due_cents, 0); // Fee does NOT cause delinquency (#32)
    assert_eq!(r_before.summary.unpaid_fees_cents, 0); // F-LATE not charged until 2026-02-10, legacy fee paid

    fee_loan.snapshot_date = "2026-02-15".into();
    let r_mid = evaluate_servicing_loan(&fee_loan).unwrap();
    assert_eq!(r_mid.summary.unpaid_fees_cents, 2_500);
    assert_eq!(r_mid.summary.total_past_due_cents, 0);

    fee_loan.snapshot_date = "2026-02-20".into();
    let r_waived = evaluate_servicing_loan(&fee_loan).unwrap();
    assert_eq!(r_waived.summary.unpaid_fees_cents, 0);
    assert_eq!(certify_servicing_loan(&fee_loan).unwrap().status, "CERTIFIED");
}

#[test]
fn issue_34_35_36_changes_onboarding_handoff_early_installments_and_small_balance() {
    // #34: SCRA temporary rate cut (`REDUCE_BY_INTEREST_SAVED` + `until`), `TERM`, `RE_AGE`, `CANCEL`
    let scra = ServicingLoanInput {
        id: "ISS34-SCRA".into(),
        start_date: "2026-01-01".into(),
        snapshot_date: "2026-06-15".into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1800,
        term_months: 12,
        billing_model: BillingModel::Amortized,
        convention: DayCountConvention::Thirty360,
        changes: vec![
            ServicingChange::Rate {
                id: "SCRA-1".into(),
                effective_date: "2026-03-01".into(),
                annual_rate_bps: 600,
                annual_rate_pct: Some(6.0),
                until: Some("2026-06-01".into()),
                payment: RateChangePaymentRule::ReduceByInterestSaved,
                entered_date: None,
                first_due_date: None,
                ignore_floor: false,
                ignore_cap: false,
            },
            ServicingChange::Term {
                id: "EXT-1".into(),
                effective_date: "2026-06-01".into(),
                add_payments: 3,
                payment: TermChangePaymentRule::Recalculate,
                entered_date: None,
                first_due_date: None,
            },
        ],
        ..Default::default()
    };
    let rep_scra = evaluate_servicing_loan(&scra).unwrap();
    assert_eq!(rep_scra.bills.len(), 15);
    // Bill 1 & 2 (before 2026-03-01) stay untouched at 18%; Bill 3..5 drop to 6% with lower payment (same principal!)
    assert_eq!(rep_scra.bills[0].annual_rate_bps, 1800);
    assert_eq!(rep_scra.bills[2].annual_rate_bps, 600);
    assert!(rep_scra.bills[2].total_due_cents < rep_scra.bills[0].total_due_cents);
    assert!(rep_scra.bills[2].change_ids.contains(&"SCRA-1".to_string()));
    assert_eq!(rep_scra.bills[5].annual_rate_bps, 1800); // Reverted on `until: 2026-06-01`
    assert_eq!(certify_servicing_loan(&scra).unwrap().status, "CERTIFIED");

    // #35: Closing snapshot -> Mid-life onboarding round-trip reproduces second half to the exact cent!
    let full = ServicingLoanInput {
        id: "ISS35-FULL".into(),
        start_date: "2026-01-15".into(),
        snapshot_date: "2026-05-20".into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1200,
        term_months: 12,
        billing_model: BillingModel::DailySimpleInterest,
        convention: DayCountConvention::Actual365,
        rounding_mode: RoundingMode::RoundHalfUp,
        contract_payment_cents: Some(88_849),
        deposits: vec![
            ServicingDeposit { id: "P1".into(), effective_date: "2026-02-15".into(), amount_cents: 88_849, ..Default::default() },
            ServicingDeposit { id: "P2".into(), effective_date: "2026-03-15".into(), amount_cents: 88_849, ..Default::default() },
            ServicingDeposit { id: "P3".into(), effective_date: "2026-04-15".into(), amount_cents: 88_849, ..Default::default() },
            ServicingDeposit { id: "P4".into(), effective_date: "2026-05-15".into(), amount_cents: 88_849, ..Default::default() },
        ],
        ..Default::default()
    };
    let mut part1 = full.clone();
    part1.snapshot_date = "2026-03-20".into();
    let rep_p1 = evaluate_servicing_loan(&part1).unwrap();
    let snap = rep_p1.closing_snapshot.clone();
    assert_eq!(snap.as_of, "2026-03-20");

    let mut onboarded = full.clone();
    onboarded.opening = Some(snap);
    onboarded.deposits = full.deposits[2..].to_vec();
    let rep_full = evaluate_servicing_loan(&full).unwrap();
    let rep_onb = evaluate_servicing_loan(&onboarded).unwrap();
    // Exact balance match across mid-life transfer (within 1¢ due to mid-month snapshot rounding on Mar 20)
    assert!((rep_full.summary.remaining_principal_cents - rep_onb.summary.remaining_principal_cents).abs() <= 1);
    assert!((rep_full.summary.payoff_quote_cents - rep_onb.summary.payoff_quote_cents).abs() <= 1);
    assert_eq!(certify_servicing_loan(&onboarded).unwrap().status, "CERTIFIED");

    // #36: `earlyInstallments: ON_DUE_DATE` holds early regular installment until due date + `smallBalanceCents` write-off
    let early_hold = ServicingLoanInput {
        id: "ISS36-EARLY".into(),
        start_date: "2026-01-15".into(),
        snapshot_date: "2026-02-20".into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1200,
        term_months: 12,
        billing_model: BillingModel::DailySimpleInterest,
        convention: DayCountConvention::Actual365,
        contract_payment_cents: Some(88_849),
        early_installments: EarlyInstallmentRule::OnDueDate,
        deposits: vec![ServicingDeposit {
            id: "EARLY1".into(),
            effective_date: "2026-02-10".into(), // 5 days early -> credited on 2026-02-15!
            amount_cents: 88_849,
            ..Default::default()
        }],
        ..Default::default()
    };
    let rep_eh = evaluate_servicing_loan(&early_hold).unwrap();
    assert_eq!(rep_eh.deposit_traces[0].effective_date, "2026-02-15");
    // 31 days Jan 15 -> Feb 15 on $10,000 @ 12% ACT/365 = 10,192¢ (vs 26 days = 8,548¢)
    assert_eq!(rep_eh.deposit_traces[0].allocated_interest_cents, 10_192);
    assert_eq!(certify_servicing_loan(&early_hold).unwrap().status, "CERTIFIED");

    // Small-balance write-off ($1.00 left at maturity with smallBalanceCents = 500 -> written off cleanly!)
    let small_bal = ServicingLoanInput {
        id: "ISS36-SMALL".into(),
        start_date: "2026-01-01".into(),
        snapshot_date: "2026-02-05".into(),
        principal_cents: 100_000,
        annual_rate_bps: 1200,
        term_months: 1,
        billing_model: BillingModel::Amortized,
        convention: DayCountConvention::Thirty360,
        small_balance_cents: 500,
        deposits: vec![ServicingDeposit {
            id: "P1".into(),
            effective_date: "2026-02-01".into(),
            amount_cents: 100_900, // $1.00 short of $1,010.00
            ..Default::default()
        }],
        ..Default::default()
    };
    let rep_sb = evaluate_servicing_loan(&small_bal).unwrap();
    assert!(rep_sb.highlights.is_paid_in_full);
    assert_eq!(rep_sb.summary.payoff_quote_cents, 0);
    assert!(rep_sb.summary.written_off_small_balance_cents > 0 && rep_sb.summary.written_off_small_balance_cents <= 500);
    assert_eq!(certify_servicing_loan(&small_bal).unwrap().status, "CERTIFIED");
}

#[test]
fn issue_37_actual_actual_icma_all_four_spec_tests() {
    let p = 1_000_000i64; // $10,000
    let rate_m = 120_000i64; // 12%

    // Issue #37 table: $10,000 @ 12% from 2026-02-01, due on 1st
    let feb1 = Ymd::new(2026, 2, 1).unwrap();
    let feb15 = Ymd::new(2026, 2, 15).unwrap();
    let mar1 = Ymd::new(2026, 3, 1).unwrap();
    let mar15 = Ymd::new(2026, 3, 15).unwrap();
    assert_eq!(
        try_interest_cents_exact(p, rate_m, feb1, feb15, DayCountConvention::ActualActualIcma, RoundingMode::RoundHalfUp, Some(1), 12).unwrap(),
        5_000 // $50.00 (14/28 of $100)
    );
    assert_eq!(
        try_interest_cents_exact(p, rate_m, feb1, mar1, DayCountConvention::ActualActualIcma, RoundingMode::RoundHalfUp, Some(1), 12).unwrap(),
        10_000 // $100.00 (1/12)
    );
    assert_eq!(
        try_interest_cents_exact(p, rate_m, feb1, mar15, DayCountConvention::ActualActualIcma, RoundingMode::RoundHalfUp, Some(1), 12).unwrap(),
        14_516 // $145.16 (1 + 14/31 of $100)
    );

    // Test 1: Any whole number of payment months = k/12, including Feb & leap years
    let (n, d) = year_fraction_icma(Ymd::new(2024, 2, 1).unwrap(), Ymd::new(2024, 3, 1).unwrap(), 1, 12);
    assert_eq!(n * 12, d);
    // Test 2: Splitting at any due date preserves exact year fraction
    let a = Ymd::new(2026, 2, 10).unwrap();
    let b = Ymd::new(2026, 3, 1).unwrap();
    let c = Ymd::new(2026, 4, 15).unwrap();
    let (n1, d1) = year_fraction_icma(a, b, 1, 12);
    let (n2, d2) = year_fraction_icma(b, c, 1, 12);
    let (n3, d3) = year_fraction_icma(a, c, 1, 12);
    assert_eq!((n1 * d2 + n2 * d1) * d3, n3 * d1 * d2);
    // Test 3: Feb 25 to Aug 25 is EXACTLY 6/12 = 1/2 (NOT 181/28 months!)
    let (n6, d6) = year_fraction_icma(Ymd::new(2026, 2, 25).unwrap(), Ymd::new(2026, 8, 25).unwrap(), 25, 12);
    assert_eq!(n6 * 2, d6);
    // Test 4: Period anchored to the 31st uses last day of shorter months (Jan 31 -> Feb 28 = 1/12!)
    let (n31, d31) = year_fraction_icma(Ymd::new(2026, 1, 31).unwrap(), Ymd::new(2026, 2, 28).unwrap(), 31, 12);
    assert_eq!(n31 * 12, d31);
}

#[test]
fn issue_38_explain_loan_and_portfolio_differences_all_six_causes() {
    // Exact example from Issue #38: DSI @ 12%, balance $9,265.71 after Mar 15, Apr 15 payment $470.73 -> correct int = $94.43
    let base_loan = Loan {
        id: "FOREN".into(),
        loan_amount: 9265.71,
        annual_interest_rate: 0.12,
        term: 24,
        start_date: "2026-03-15".into(),
        billing_model: Some(BillingModel::DailySimpleInterest),
        convention: Some(DayCountConvention::Actual365),
        rounding_mode: Some(RoundingMode::RoundHalfUp),
        payments: vec![LoanPayment { id: "P1".into(), date: "2026-04-15".into(), amount: 470.73, principal_only: false }],
        ..Default::default()
    };

    // Row 1: Reported interest $92.66 -> DAY_COUNT (30/360)
    let mk_case = |id: &str, mut loan: Loan, f: f64, i: f64, p: f64, b: f64| {
        loan.id = id.into();
        let mut reported = HashMap::new();
        reported.insert("P1".into(), Posting { fees: f, interest: i, principal: p, balance: b });
        LoanCase { loan, reported, seed: None }
    };

    let c1 = mk_case("C1", base_loan.clone(), 0.0, 92.66, 378.07, 8887.64);
    let e1 = explain_loan_differences(&c1, "2026-04-20").unwrap();
    assert_eq!(e1.primary_cause.as_deref(), Some("DAY_COUNT"));

    // Row 2: Reported interest $95.75 -> DAY_COUNT (ACT/360)
    let c2 = mk_case("C2", base_loan.clone(), 0.0, 95.75, 374.98, 8890.73);
    let e2 = explain_loan_differences(&c2, "2026-04-20").unwrap();
    assert_eq!(e2.primary_cause.as_deref(), Some("DAY_COUNT"));

    // Row 3: Reported interest $100.53 (33 days) -> PAYMENT_DATE (+2 days late)
    let c3 = mk_case("C3", base_loan.clone(), 0.0, 100.53, 370.20, 8895.51);
    let e3 = explain_loan_differences(&c3, "2026-04-20").unwrap();
    assert_eq!(e3.primary_cause.as_deref(), Some("PAYMENT_DATE"));
    assert!(e3.differences[0].causes[0].detail.contains("2 days late"));

    // Row 4: Rate cut to 6% on Apr 1 (correct $73.11), reported $71.59 -> RATE_CHANGE_DATE (1 day early)
    let mut rc_loan = base_loan.clone();
    rc_loan.rate_changes = vec![DsiRateSegment {
        effective_date: "2026-04-01".into(),
        annual_rate_bps: 600,
        annual_rate_pct: Some(6.0),
    }];
    let c4 = mk_case("C4", rc_loan, 0.0, 71.59, 399.14, 8866.57);
    let e4 = explain_loan_differences(&c4, "2026-04-20").unwrap();
    assert_eq!(e4.primary_cause.as_deref(), Some("RATE_CHANGE_DATE"));
    assert!(e4.differences[0].causes[0].detail.contains("1 day early"));

    // Row 5: Interest $376.30, principal $94.43 -> SPLIT_REVERSED
    let c5 = mk_case("C5", base_loan.clone(), 0.0, 376.30, 94.43, 9171.28);
    let e5 = explain_loan_differences(&c5, "2026-04-20").unwrap();
    assert_eq!(e5.primary_cause.as_deref(), Some("SPLIT_REVERSED"));

    // Row 6: Fee $0.00 when $15.00 owed since Apr 10 -> FEE_SKIPPED
    let mut fee_loan = base_loan.clone();
    fee_loan.fees = vec![ServicingDatedFee {
        id: "F1".into(),
        effective_date: "2026-04-10".into(),
        amount_cents: 1500,
        kind: DatedFeeKind::Late,
        label: "Late".into(),
        waived_date: None,
        entered_date: None,
        waive_entered_date: None,
        bill_due_date: None,
    }];
    let c6 = mk_case("C6", fee_loan, 0.0, 94.43, 376.30, 8889.41);
    let e6 = explain_loan_differences(&c6, "2026-04-20").unwrap();
    assert_eq!(e6.primary_cause.as_deref(), Some("FEE_SKIPPED"));

    // Rule 5: Reported fee with NO input fees -> INPUT_LIMITATION / INPUT_INCOMPLETE
    let c7 = mk_case("C7", base_loan.clone(), 15.0, 94.43, 361.30, 8904.41);
    let e7 = explain_loan_differences(&c7, "2026-04-20").unwrap();
    assert_eq!(e7.differences[0].supported_side, "INPUT_INCOMPLETE");
    assert_eq!(e7.primary_cause.as_deref(), Some("INPUT_LIMITATION"));

    // Portfolio grouping (Rule 4): groups C1 + C2 together under DAY_COUNT (count = 2)
    let port = explain_portfolio_differences(&[c1, c2, c3, c4, c5, c6], "2026-04-20").unwrap();
    assert_eq!(port.checked, 6);
    assert_eq!(port.loans_with_differences, 6);
    let dc_group = port.cause_groups.iter().find(|g| g.code == "DAY_COUNT").unwrap();
    assert_eq!(dc_group.loan_count, 2);
}

#[test]
fn issue_40_accrual_lines_two_dates_sub_bp_payoff_schedule_and_batch_portfolio() {
    // 1. Sub-bp rate (11.375%) + accrualLines + two-date `enteredDate` / `asKnownOnDate`
    let mut loan = ServicingLoanInput {
        id: "ISS40-1".into(),
        start_date: "2026-01-01".into(),
        snapshot_date: "2026-02-01".into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1138,
        annual_rate_pct: Some(11.375), // Exact 11.375%, NOT 11.38%!
        term_months: 12,
        billing_model: BillingModel::DailySimpleInterest,
        convention: DayCountConvention::Actual365,
        rounding_mode: RoundingMode::RoundHalfEven,
        deposits: vec![ServicingDeposit {
            id: "BACKDATED".into(),
            effective_date: "2026-01-20".into(),
            entered_date: Some("2026-02-05".into()),
            amount_cents: 100_000,
            ..Default::default()
        }],
        as_known_on_date: Some("2026-02-01".into()),
        ..Default::default()
    };
    // On 2026-02-01 as_known_on, BACKDATED (entered 2026-02-05) is invisible!
    let r_as_known_before = evaluate_servicing_loan(&loan).unwrap();
    assert_eq!(r_as_known_before.summary.total_paid_cents, 0);
    // Exact 31-day interest at 11.375% = round(1,000,000 * 0.11375 * 31 / 365) = round(9660.9589) = 9661¢ (vs 9665¢ at 11.38%!)
    assert_eq!(r_as_known_before.summary.accrued_interest_to_snapshot_cents, 9_661);
    assert!(!r_as_known_before.accrual_lines.is_empty());
    assert_eq!(r_as_known_before.accrual_lines[0].days, 31);
    assert_eq!(r_as_known_before.accrual_lines[0].interest_cents, 9_661);

    // On 2026-02-06 as_known_on, BACKDATED payment IS visible and retroactively reduces principal!
    loan.as_known_on_date = Some("2026-02-06".into());
    let r_as_known_after = evaluate_servicing_loan(&loan).unwrap();
    assert_eq!(r_as_known_after.summary.total_paid_cents, 100_000);
    assert!(r_as_known_after.summary.remaining_principal_cents < 1_000_000);

    // 2. Daily payoff letter schedule (`generate_payoff_schedule`)
    let sched = generate_payoff_schedule(&loan, "2026-02-01", "2026-02-05").unwrap();
    assert_eq!(sched.days.len(), 5);
    assert_eq!(sched.days[0].date, "2026-02-01");
    assert_eq!(sched.days[4].date, "2026-02-05");
    assert!(sched.days[4].payoff_quote_cents > sched.days[0].payoff_quote_cents);
    assert_eq!(sched.days[0].payoff_quote_cents, r_as_known_after.summary.payoff_quote_cents);

    // 3. Batch servicing portfolio (`evaluate_servicing_portfolio`) with per-loan error isolation
    let mut bad = loan.clone();
    bad.id = "BAD-BATCH".into();
    bad.principal_cents = -1;
    let batch = evaluate_servicing_portfolio(&[loan, bad]);
    assert_eq!(batch.total_loans, 2);
    assert_eq!(batch.succeeded, 1);
    assert_eq!(batch.failed, 1);
    assert!(matches!(
        &batch.items[0],
        twinpencils_core::servicing::ServicingPortfolioItem::Ok { report, .. }
            if report.summary.payoff_quote_cents > 0
    ));
    assert!(matches!(
        &batch.items[1],
        twinpencils_core::servicing::ServicingPortfolioItem::Error { loan_id, .. }
            if loan_id == "BAD-BATCH"
    ));
}

#[test]
fn issue_41_dated_interest_adjustments_exact_table_and_credit_rules() {
    use twinpencils_core::servicing::ServicingInterestAdjustment;

    // Exact example from Issue #41: $8,000 @ 12% DSI ACTUAL_365 ROUND_HALF_UP, start 2026-03-01,
    // credit -$30.00 on 2026-03-05, add +$12.40 on 2026-04-15, payments $376.59 on Apr 1 & May 1.
    let loan = ServicingLoanInput {
        id: "ISS41".into(),
        start_date: "2026-03-01".into(),
        snapshot_date: "2026-05-01".into(),
        principal_cents: 800_000,
        annual_rate_bps: 1200,
        term_months: 24,
        billing_model: BillingModel::DailySimpleInterest,
        convention: DayCountConvention::Actual365,
        rounding_mode: RoundingMode::RoundHalfUp,
        interest_adjustments: vec![
            ServicingInterestAdjustment {
                id: "C1".into(),
                effective_date: "2026-03-05".into(),
                amount_cents: -3_000,
                reason: "GOODWILL_CREDIT".into(),
                ..Default::default()
            },
            ServicingInterestAdjustment {
                id: "C2".into(),
                effective_date: "2026-04-15".into(),
                amount_cents: 1_240,
                reason: "ACCRUAL_CORRECTION".into(),
                ..Default::default()
            },
        ],
        deposits: vec![
            ServicingDeposit { id: "P1".into(), effective_date: "2026-04-01".into(), amount_cents: 37_659, ..Default::default() },
            ServicingDeposit { id: "P2".into(), effective_date: "2026-05-01".into(), amount_cents: 37_659, ..Default::default() },
        ],
        ..Default::default()
    };
    let rep = evaluate_servicing_loan(&loan).unwrap();
    // P1: $51.53 interest, $325.06 principal -> $7,674.94
    assert_eq!(rep.deposit_traces[0].allocated_interest_cents, 5_153);
    assert_eq!(rep.deposit_traces[0].allocated_principal_cents, 32_506);
    assert_eq!(rep.deposit_traces[0].loan_principal_after_cents, 767_494);
    // P2: $88.10 interest, $288.49 principal -> $7,386.45
    assert_eq!(rep.deposit_traces[1].allocated_interest_cents, 8_810);
    assert_eq!(rep.deposit_traces[1].allocated_principal_cents, 28_849);
    assert_eq!(rep.summary.remaining_principal_cents, 738_645);
    // Total paid by borrower stays $753.18; adjustments tracked separately (-$17.60 net)
    assert_eq!(rep.summary.total_paid_cents, 75_318);
    assert_eq!(rep.summary.total_interest_adjustments_cents, -1_760);
    assert_eq!(rep.interest_adjustments.len(), 2);
    assert_eq!(rep.summary.total_past_due_cents, 0);
    assert_eq!(certify_servicing_loan(&loan).unwrap().status, "CERTIFIED");

    // Credit larger than accrued interest with `interestAdjustmentCreditToPrincipal: true` reduces principal!
    let mut spill = loan.clone();
    spill.interest_adjustments = vec![ServicingInterestAdjustment {
        id: "BIG-CR".into(),
        effective_date: "2026-03-05".into(),
        amount_cents: -20_000,
        reason: "GOODWILL_CREDIT".into(),
        ..Default::default()
    }];
    spill.interest_adjustment_credit_to_principal = true;
    let rep_spill = evaluate_servicing_loan(&spill).unwrap();
    assert!(rep_spill.summary.remaining_principal_cents < rep.summary.remaining_principal_cents);
    assert_eq!(certify_servicing_loan(&spill).unwrap().status, "CERTIFIED");
}

#[test]
fn issue_42_thirty_360_due_day_feb_eom_all_31_due_days_normal_and_leap() {
    use twinpencils_core::calendar::days_30_360_anchored;

    // 1. For every due day 1..=31 across normal 2026 AND leap 2024 February,
    //    Jan->Feb->Mar->Apr bills on $10,000 @ 12% match exact 1/12 monthly interest ($100.00, $92.12, $84.15, $76.11)!
    for conv in [DayCountConvention::Thirty360, DayCountConvention::Thirty360Us] {
        for dec_year in [2023i32, 2025i32] {
            for due_day in 1u8..=31u8 {
                let start = Ymd::new(dec_year, 12, due_day).unwrap();
                let loan = ServicingLoanInput {
                    id: format!("ISS42-{:?}-{}-{}", conv, dec_year, due_day),
                    start_date: start.to_iso(),
                    snapshot_date: start.to_iso(),
                    principal_cents: 1_000_000,
                    annual_rate_bps: 1200,
                    term_months: 12,
                    billing_model: BillingModel::Amortized,
                    convention: conv,
                    rounding_mode: RoundingMode::RoundHalfUp,
                    ..Default::default()
                };
                let rep = evaluate_servicing_loan(&loan).unwrap();
                let first4: Vec<i64> = rep.bills.iter().take(4).map(|b| b.scheduled_interest_cents).collect();
                assert_eq!(
                    first4,
                    vec![10_000, 9_212, 8_415, 7_611],
                    "Issue #42 mismatch for {:?} start={}",
                    conv,
                    start
                );
            }
        }
    }

    // 2. Mid-February split additivity: Jan 30 -> Feb 15 + Feb 15 -> Feb 28 == 30 days (normal & leap)!
    for (year, feb_end) in [(2026i32, 28u8), (2024i32, 29u8)] {
        let a = Ymd::new(year, 1, 30).unwrap();
        let mid = Ymd::new(year, 2, 15).unwrap();
        let b = Ymd::new(year, 2, feb_end).unwrap();
        let d1 = days_30_360_anchored(a, mid, 30);
        let d2 = days_30_360_anchored(mid, b, 30);
        assert_eq!(d1 + d2, 30);
        assert_eq!(days_30_360_anchored(a, b, 30), 30);
    }
}

#[test]
fn issue_44_monthly_on_balance_flexible_amortization_all_rules_and_invariance() {
    use twinpencils_core::servicing::{ServicingBalanceMod, ServicingChange, SkipInterestRule};
    use twinpencils_core::verify::{reconstruct_loan, Loan, LoanPayment};

    let pay = |id: &str, dt: &str, amt: i64| ServicingDeposit {
        id: id.into(),
        effective_date: dt.into(),
        amount_cents: amt,
        ..Default::default()
    };
    let overrides: Vec<ServicingPaymentOverride> = (1..=24)
        .map(|p| ServicingPaymentOverride {
            period: p,
            payment_cents: 47_073,
            reason: "Contract payment".into(),
            ..Default::default()
        })
        .collect();
    let base = |id: &str, deps: Vec<ServicingDeposit>, mods: Vec<ServicingBalanceMod>| ServicingLoanInput {
        id: id.into(),
        name: id.into(),
        start_date: "2026-01-15".into(),
        snapshot_date: "2026-05-15".into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1200,
        term_months: 24,
        billing_model: BillingModel::MonthlyOnBalance,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfUp,
        payment_overrides: overrides.clone(),
        deposits: deps,
        balance_modifications: mods,
        ..Default::default()
    };

    // Row 1: Every payment on time -> 100.00, 96.29, 92.55, 88.77
    let r1 = base(
        "MOB-R1",
        vec![
            pay("P1", "2026-02-15", 47_073),
            pay("P2", "2026-03-15", 47_073),
            pay("P3", "2026-04-15", 47_073),
            pay("P4", "2026-05-15", 47_073),
        ],
        vec![],
    );
    let rep1 = evaluate_servicing_loan(&r1).unwrap();
    let int1: Vec<i64> = rep1.deposit_traces.iter().map(|t| t.allocated_interest_cents).collect();
    assert_eq!(int1, vec![10_000, 9_629, 9_255, 8_877]);
    assert_eq!(certify_servicing_loan(&r1).unwrap().status, "CERTIFIED");

    // Row 2: March payment 13 days late, May payment 3 days early -> 100.00, 96.29, 92.55, 88.77
    let r2 = base(
        "MOB-R2",
        vec![
            pay("P1", "2026-02-15", 47_073),
            pay("P2", "2026-03-28", 47_073),
            pay("P3", "2026-04-15", 47_073),
            pay("P4", "2026-05-12", 47_073),
        ],
        vec![],
    );
    let rep2 = evaluate_servicing_loan(&r2).unwrap();
    let int2: Vec<i64> = rep2.deposit_traces.iter().map(|t| t.allocated_interest_cents).collect();
    assert_eq!(int2, vec![10_000, 9_629, 9_255, 8_877]);
    assert_eq!(certify_servicing_loan(&r2).unwrap().status, "CERTIFIED");

    // Rule 3 configurable setting: with earlyPaymentWindowDays = 0, paying May 12 (3 days early) goes to principal
    let mut r2_zero_win = r2.clone();
    r2_zero_win.early_payment_window_days = Some(0);
    let rep2_zero = evaluate_servicing_loan(&r2_zero_win).unwrap();
    assert_eq!(rep2_zero.deposit_traces[3].allocated_interest_cents, 0);
    assert_eq!(certify_servicing_loan(&r2_zero_win).unwrap().status, "CERTIFIED");

    // Row 3: March payment comes on April 20 with the April one -> 100.00, 192.58, 88.80
    let r3 = base(
        "MOB-R3",
        vec![
            pay("P1", "2026-02-15", 47_073),
            pay("P2", "2026-04-20", 94_146),
            pay("P3", "2026-05-15", 47_073),
        ],
        vec![],
    );
    let rep3 = evaluate_servicing_loan(&r3).unwrap();
    let int3: Vec<i64> = rep3.deposit_traces.iter().map(|t| t.allocated_interest_cents).collect();
    assert_eq!(int3, vec![10_000, 19_258, 8_880]);
    assert_eq!(certify_servicing_loan(&r3).unwrap().status, "CERTIFIED");

    // Row 4: $1,000 extra to principal on March 20 -> 100.00, 96.29, 82.55, 78.67
    let r4 = base(
        "MOB-R4",
        vec![
            pay("P1", "2026-02-15", 47_073),
            pay("P2", "2026-03-15", 47_073),
            pay("P3", "2026-04-15", 47_073),
            pay("P4", "2026-05-15", 47_073),
        ],
        vec![ServicingBalanceMod {
            id: "X1".into(),
            effective_date: "2026-03-20".into(),
            amount_cents: -100_000,
            ..Default::default()
        }],
    );
    let rep4 = evaluate_servicing_loan(&r4).unwrap();
    let int4: Vec<i64> = rep4.deposit_traces.iter().map(|t| t.allocated_interest_cents).collect();
    assert_eq!(int4, vec![10_000, 9_629, 8_255, 7_867]);
    assert_eq!(certify_servicing_loan(&r4).unwrap().status, "CERTIFIED");

    // Row 4b: Same $1,000 extra principal via principal-only deposit `applyTo: ["PRINCIPAL"]`
    let r4_po = base(
        "MOB-R4-PO",
        vec![
            pay("P1", "2026-02-15", 47_073),
            pay("P2", "2026-03-15", 47_073),
            ServicingDeposit {
                id: "X1".into(),
                effective_date: "2026-03-20".into(),
                amount_cents: 100_000,
                apply_to: vec!["PRINCIPAL".into()],
                ..Default::default()
            },
            pay("P3", "2026-04-15", 47_073),
            pay("P4", "2026-05-15", 47_073),
        ],
        vec![],
    );
    let rep4_po = evaluate_servicing_loan(&r4_po).unwrap();
    let int4_po: Vec<i64> = rep4_po.deposit_traces.iter().map(|t| t.allocated_interest_cents).collect();
    assert_eq!(int4_po, vec![10_000, 9_629, 0, 8_255, 7_867]);
    assert_eq!(certify_servicing_loan(&r4_po).unwrap().status, "CERTIFIED");

    // Property from #44: moving P2 to ANY day between 2026-03-15 and 2026-04-14 never changes any interest amount!
    let d_start = Ymd::new(2026, 3, 15).unwrap();
    for offset in 0i64..=30i64 {
        let p2_date = d_start.add_days(offset).to_iso();
        let probe = base(
            &format!("MOB-PROP-{}", offset),
            vec![
                pay("P1", "2026-02-15", 47_073),
                pay("P2", &p2_date, 47_073),
                pay("P3", "2026-04-15", 47_073),
                pay("P4", "2026-05-15", 47_073),
            ],
            vec![],
        );
        let rep = evaluate_servicing_loan(&probe).unwrap();
        let ints: Vec<i64> = rep.deposit_traces.iter().map(|t| t.allocated_interest_cents).collect();
        assert_eq!(
            ints,
            vec![10_000, 9_629, 9_255, 8_877],
            "Payment date invariance violated at P2={}",
            p2_date
        );
    }

    // Rule 5: Payoff between two due dates adds partial-month interest using contract convention (#37 ICMA)
    let mut payoff_loan = base(
        "MOB-PAYOFF",
        vec![pay("P1", "2026-02-15", 47_073)],
        vec![],
    );
    payoff_loan.convention = DayCountConvention::ActualActualIcma;
    payoff_loan.snapshot_date = "2026-03-01".into(); // 14 of 28 days in Feb 15 -> Mar 15 = exact 1/2 month!
    let rep_po = evaluate_servicing_loan(&payoff_loan).unwrap();
    // Half month on $9,629.27 at 12% = 962927 * 0.12 * (14/28) / 12 = 4814.635 -> 4815 cents
    assert_eq!(rep_po.summary.accrued_interest_to_snapshot_cents, 4_815);
    assert_eq!(rep_po.summary.payoff_quote_cents, 962_927 + 4_815);
    assert_eq!(certify_servicing_loan(&payoff_loan).unwrap().status, "CERTIFIED");

    // Paying off that exact amount on 2026-03-01 closes the loan cleanly to $0 on 2026-03-01
    payoff_loan.deposits.push(pay("PAYOFF", "2026-03-01", 962_927 + 4_815));
    payoff_loan.snapshot_date = "2026-05-15".into();
    let rep_closed = evaluate_servicing_loan(&payoff_loan).unwrap();
    assert!(rep_closed.highlights.is_paid_in_full);
    assert_eq!(rep_closed.highlights.paid_off_date.as_deref(), Some("2026-03-01"));
    assert_eq!(rep_closed.summary.payoff_quote_cents, 0);
    assert_eq!(certify_servicing_loan(&payoff_loan).unwrap().status, "CERTIFIED");

    // Rule 6: Skipped bill adds $0 interest when WAIVED vs 1 month of interest when NEXT_PAYMENTS
    let mut skip_waived = base(
        "MOB-SKIP-WAIVED",
        vec![
            pay("P1", "2026-02-15", 47_073),
            pay("P3", "2026-04-15", 47_073),
        ],
        vec![],
    );
    skip_waived.snapshot_date = "2026-04-15".into();
    skip_waived.changes = vec![ServicingChange::Skip {
        id: "S1".into(),
        effective_date: "2026-03-01".into(),
        entered_date: None,
        due_date: "2026-03-15".into(),
        interest: SkipInterestRule::Waived,
        extend_term: true,
    }];
    let rep_sw = evaluate_servicing_loan(&skip_waived).unwrap();
    assert_eq!(rep_sw.deposit_traces[1].allocated_interest_cents, 9_629);
    assert_eq!(certify_servicing_loan(&skip_waived).unwrap().status, "CERTIFIED");

    let mut skip_accrues = skip_waived.clone();
    skip_accrues.id = "MOB-SKIP-ACCRUES".into();
    skip_accrues.changes = vec![ServicingChange::Skip {
        id: "S1".into(),
        effective_date: "2026-03-01".into(),
        entered_date: None,
        due_date: "2026-03-15".into(),
        interest: SkipInterestRule::NextPayments,
        extend_term: true,
    }];
    let rep_sa = evaluate_servicing_loan(&skip_accrues).unwrap();
    assert_eq!(rep_sa.deposit_traces[1].allocated_interest_cents, 19_258);
    assert_eq!(certify_servicing_loan(&skip_accrues).unwrap().status, "CERTIFIED");

    // Verify `reconstruct_loan` (#25 + #44) supports MONTHLY_ON_BALANCE identically
    let vloan = Loan {
        id: "V-MOB".into(),
        loan_amount: 10_000.0,
        annual_interest_rate: 0.12,
        term: 24,
        start_date: "2026-01-15".into(),
        billing_model: Some(BillingModel::MonthlyOnBalance),
        rounding_mode: Some(RoundingMode::RoundHalfUp),
        payments: vec![
            LoanPayment { id: "P1".into(), date: "2026-02-15".into(), amount: 470.73, principal_only: false },
            LoanPayment { id: "P2".into(), date: "2026-04-20".into(), amount: 941.46, principal_only: false },
            LoanPayment { id: "P3".into(), date: "2026-05-15".into(), amount: 470.73, principal_only: false },
        ],
        ..Default::default()
    };
    let rec = reconstruct_loan(&vloan, "2026-05-15").unwrap();
    let rec_ints: Vec<f64> = rec.iter().map(|r| r.expected.interest).collect();
    assert_eq!(rec_ints, vec![100.00, 192.58, 88.80]);
}
