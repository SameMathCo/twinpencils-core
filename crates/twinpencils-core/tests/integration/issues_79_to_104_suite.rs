//! Comprehensive Regression & Feature Conformance Suite for GitHub Issues #79–#100 & #102–#104 (v0.3.0).

use serde_json::json;
use std::collections::HashMap;
use twinpencils_core::calendar::{
    calculate_payoff_quote_with_rate_pct, compare_calendars_with_rate_pct, DayCountConvention,
};
use twinpencils_core::date::Ymd;
use twinpencils_core::dsi::{evaluate_dsi_three_view, DsiRateSegment, DsiReamortInput};
use twinpencils_core::fee_ledger::{replay_fee_ledger, FeeLedgerContract, FeeLedgerInput};
use twinpencils_core::fixed_monthly::try_build_fixed_monthly_schedule_with_rate_pct;
use twinpencils_core::formal_proofs::certify_servicing_loan;
use twinpencils_core::rounding::{
    infer_rounding_policy_with_rate_pct, simulate_rounding_lifecycle, ResiduePolicy, RoundingMode,
    RoundingSimulationInput,
};
use twinpencils_core::servicing::{
    evaluate_servicing_loan, evaluate_servicing_portfolio_values,
    evaluate_servicing_portfolio_with_options, find_modification_terms, month_end_portfolio_totals,
    month_end_totals, split_between_owners, AddToPrincipalAmount, AllocationStrategy, BillingModel,
    DatedFeeKind, FindModificationTermsInput, LateFeeCalcMode, ModifyPastDueBillsRule,
    ModifyUnpaidInterestRule, MonthEndPortfolioTotalsInput, MonthEndTotalsInput, OwnerShareSpec,
    OwnerSplitCashFlow, PaymentFrequency, RateChangePaymentRule,
    ServicingBalanceMod, ServicingChange, ServicingDatedFee, ServicingDeposit,
    ServicingDueDateOverride, ServicingLateFeeCalculation, ServicingLateFeeRule,
    ServicingLoanInput, ServicingPortfolioItem, ServicingPortfolioOptions,
    ServicingReportSection, SetAsideDueOn, SkipInterestRule, SplitBetweenOwnersInput,
    TermChangePaymentRule,
};
use twinpencils_core::timing::{
    evaluate_payment_timing, infer_payment_timing_rule, AccrualStartConvention, HolidayCalendar,
    TimingEvaluationInput,
};
use twinpencils_core::verify::{
    explain_loan_differences, explain_loan_differences_value, explain_portfolio_differences_values,
    verify_loan_value, verify_portfolio_values, Loan, LoanCase, LoanPayment, Posting,
};

fn base_12k_18pct(billing_model: BillingModel) -> ServicingLoanInput {
    ServicingLoanInput {
        id: "A".into(),
        name: "A".into(),
        start_date: "2026-01-15".into(),
        snapshot_date: "2026-07-20".into(),
        principal_cents: 1_200_000,
        annual_rate_bps: 1800,
        annual_rate_pct: Some(18.0),
        term_months: 36,
        contract_payment_cents: Some(43_383),
        billing_model,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfUp,
        ..Default::default()
    }
}

fn dep(id: &str, date: &str, cents: i64) -> ServicingDeposit {
    ServicingDeposit {
        id: id.into(),
        effective_date: date.into(),
        amount_cents: cents,
        active: true,
        ..Default::default()
    }
}

#[test]
fn issue_79_monthly_on_balance_tila_matches_bills_to_the_cent() {
    let mut l = base_12k_18pct(BillingModel::MonthlyOnBalance);
    l.contract_payment_cents = None;
    l.snapshot_date = "2026-01-15".into();
    let r = evaluate_servicing_loan(&l).unwrap();
    let bill_sum: i64 = r.bills.iter().map(|b| b.total_due_cents).sum();
    let bill_int: i64 = r.bills.iter().map(|b| b.scheduled_interest_cents).sum();
    assert_eq!(r.tila.total_of_payments_cents, bill_sum);
    assert_eq!(r.tila.finance_charge_cents, bill_int);
    assert_eq!(r.tila.amount_financed_cents, 1_200_000);
    assert!((r.tila.annual_percentage_rate_pct - 18.0).abs() <= 0.01);
    assert_eq!(certify_servicing_loan(&l).unwrap().status, "CERTIFIED");
}

#[test]
fn issue_80_amortized_early_prepay_preserves_real_principal_and_separates_unearned_interest() {
    let mut l = base_12k_18pct(BillingModel::Amortized);
    l.snapshot_date = "2026-02-20".into();
    // Pay 3 months at once on Feb 15 -> prepaid future bills 2 & 3 include unearned future interest
    l.deposits = vec![dep("P1", "2026-02-15", 43_383 * 3)];
    let r = evaluate_servicing_loan(&l).unwrap();
    // Principal conservation MUST hold to the exact cent!
    assert_eq!(
        r.summary.total_paid_principal_cents + r.summary.remaining_principal_cents,
        l.principal_cents
    );
    assert!(r.summary.unearned_interest_paid_cents > 0);
    assert_eq!(
        r.summary.payoff_quote_cents,
        (r.summary.remaining_principal_cents
            + r.summary.accrued_interest_to_snapshot_cents
            - r.summary.unearned_interest_paid_cents)
            .max(0)
            + r.summary.unpaid_fees_cents
    );
    assert_eq!(certify_servicing_loan(&l).unwrap().status, "CERTIFIED");

    // Paying off the exact payoff quote closes cleanly with principal conservation intact
    let po = r.summary.payoff_quote_cents;
    l.deposits.push(dep("PO", "2026-02-20", po));
    let closed = evaluate_servicing_loan(&l).unwrap();
    assert!(closed.highlights.is_paid_in_full);
    assert_eq!(closed.summary.remaining_principal_cents, 0);
    assert_eq!(closed.summary.total_paid_principal_cents, l.principal_cents);
    assert_eq!(closed.summary.payoff_quote_cents, 0);
    assert_eq!(certify_servicing_loan(&l).unwrap().status, "CERTIFIED");
}

#[test]
fn issue_81_and_85_opening_interest_only_and_semi_monthly_handoff_parity() {
    // #81: IO handoff parity across all 3 billing models
    for bm in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        let mut full = ServicingLoanInput {
            id: "IO-H".into(),
            name: "IO Handoff".into(),
            start_date: "2026-01-15".into(),
            snapshot_date: "2026-06-20".into(),
            principal_cents: 1_500_000,
            annual_rate_bps: 1400,
            annual_rate_pct: Some(14.0),
            term_months: 36,
            interest_only_periods: 6,
            contract_payment_cents: Some(59_548),
            billing_model: bm,
            allocation_strategy: AllocationStrategy::Fifo,
            convention: DayCountConvention::Thirty360,
            rounding_mode: RoundingMode::RoundHalfUp,
            deposits: vec![
                dep("P1", "2026-02-15", 17_500),
                dep("P2", "2026-03-15", 17_500),
                dep("P3", "2026-04-15", 17_500),
                dep("P4", "2026-05-15", 17_500),
                dep("P5", "2026-06-15", 17_500),
            ],
            ..Default::default()
        };
        let r_full = evaluate_servicing_loan(&full).unwrap();

        let mut stop = full.clone();
        stop.snapshot_date = "2026-04-15".into();
        stop.deposits.truncate(3);
        let cs = evaluate_servicing_loan(&stop).unwrap().closing_snapshot;
        assert_eq!(cs.interest_only_periods_left, Some(3), "bm={:?}", bm);

        let mut cont = full.clone();
        cont.opening = Some(cs);
        cont.deposits = full.deposits.split_off(3);
        let r_cont = evaluate_servicing_loan(&cont).unwrap();
        assert_eq!(r_cont.summary.total_past_due_cents, 0, "bm={:?}", bm);
        assert_eq!(
            r_cont.summary.remaining_principal_cents,
            r_full.summary.remaining_principal_cents,
            "bm={:?}",
            bm
        );
        assert_eq!(certify_servicing_loan(&cont).unwrap().status, "CERTIFIED");
    }

    // #85: Semi-monthly dueDays preserved across handoff
    let mut sm = ServicingLoanInput {
        id: "SM-H".into(),
        name: "SM Handoff".into(),
        start_date: "2026-01-20".into(),
        snapshot_date: "2026-02-28".into(),
        principal_cents: 400_000,
        annual_rate_bps: 2400,
        annual_rate_pct: Some(24.0),
        term_months: 24,
        payment_frequency: PaymentFrequency::SemiMonthly,
        first_due_date: Some("2026-01-31".into()),
        due_days: Some([15, 31]),
        contract_payment_cents: Some(18_760),
        billing_model: BillingModel::DailySimpleInterest,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::Actual365,
        rounding_mode: RoundingMode::RoundHalfUp,
        deposits: vec![
            dep("P1", "2026-01-31", 18_760),
            dep("P2", "2026-02-15", 18_760),
            dep("P3", "2026-02-28", 18_760),
        ],
        ..Default::default()
    };
    let cs_sm = evaluate_servicing_loan(&sm).unwrap().closing_snapshot;
    assert_eq!(cs_sm.due_days, Some([15, 31]));
    sm.opening = Some(cs_sm);
    sm.snapshot_date = "2026-04-15".into();
    sm.deposits = vec![
        dep("P4", "2026-03-15", 18_760),
        dep("P5", "2026-03-31", 18_760),
        dep("P6", "2026-04-15", 18_760),
    ];
    let r_sm = evaluate_servicing_loan(&sm).unwrap();
    let due_dates: Vec<&str> = r_sm.bills.iter().take(4).map(|b| b.due_date.as_str()).collect();
    assert_eq!(due_dates, vec!["2026-03-15", "2026-03-31", "2026-04-15", "2026-04-30"]);
    assert_eq!(r_sm.summary.total_past_due_cents, 0);
}

#[test]
fn issue_82_and_83_real_date_solver_and_projected_payoff_accuracy() {
    // #82: IO + ACTUAL_360 + balloon level payment keeps last bill close to regular payment (no $895 jump)
    let io_act = ServicingLoanInput {
        id: "IO-ACT".into(),
        name: "IO ACT360".into(),
        start_date: "2026-01-15".into(),
        snapshot_date: "2026-01-15".into(),
        principal_cents: 2_920_000,
        annual_rate_bps: 1391,
        annual_rate_pct: Some(13.91),
        term_months: 60,
        interest_only_periods: 3,
        balloon_payment_cents: Some(500_000),
        billing_model: BillingModel::DailySimpleInterest,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::Actual360,
        rounding_mode: RoundingMode::RoundHalfUp,
        ..Default::default()
    };
    let r_io = evaluate_servicing_loan(&io_act).unwrap();
    let reg = r_io.bills[3].total_due_cents;
    let last_ex_balloon = r_io.bills.last().unwrap().total_due_cents - 500_000;
    assert!((last_ex_balloon - reg).abs() <= 200, "reg={} last_ex_balloon={}", reg, last_ex_balloon);

    // #83: 6 IO months on day 1 -> projected payoff is 2029-01-15 (36 payments, NOT 30!)
    let mut io6 = base_12k_18pct(BillingModel::DailySimpleInterest);
    io6.contract_payment_cents = None;
    io6.snapshot_date = "2026-01-15".into();
    io6.interest_only_periods = 6;
    let r_io6 = evaluate_servicing_loan(&io6).unwrap();
    assert_eq!(r_io6.summary.projected_payoff_date.as_deref(), Some("2029-01-15"));
    assert_eq!(r_io6.summary.projected_remaining_payments, 36);

    // #83: $250 for 6 months -> projected final matches bills.last() ($2,070.81), and currentPaymentCents updates!
    let paid6: Vec<ServicingDeposit> = ["2026-02-15", "2026-03-15", "2026-04-15", "2026-05-15", "2026-06-15", "2026-07-15"]
        .iter()
        .map(|d| dep(d, d, 43_383))
        .collect();
    let mut lower = base_12k_18pct(BillingModel::DailySimpleInterest);
    lower.deposits = paid6.clone();
    lower.changes = vec![ServicingChange::Payment {
        id: "H".into(),
        effective_date: "2026-07-16".into(),
        entered_date: None,
        payment_cents: 25_000,
        first_due_date: "2026-08-15".into(),
        last_due_date: Some("2027-01-15".into()),
    }];
    let r_low = evaluate_servicing_loan(&lower).unwrap();
    assert_eq!(r_low.summary.current_payment_cents, 25_000);
    assert_eq!(r_low.summary.projected_payoff_date.as_deref(), Some("2029-01-15"));
    assert_eq!(r_low.summary.projected_final_payment_cents, Some(207_081));

    // #83: Seen on 07-20 vs 07-21 both project the exact same $433.74 final payment (no mid-period double rounding!)
    let mut s20 = base_12k_18pct(BillingModel::DailySimpleInterest);
    s20.deposits = paid6;
    s20.snapshot_date = "2026-07-20".into();
    let mut s21 = s20.clone();
    s21.snapshot_date = "2026-07-21".into();
    assert_eq!(
        evaluate_servicing_loan(&s20).unwrap().summary.projected_final_payment_cents,
        evaluate_servicing_loan(&s21).unwrap().summary.projected_final_payment_cents
    );
}

#[test]
fn issue_84_return_and_waive_entered_dates_respect_as_known_on_date() {
    let mut base = ServicingLoanInput {
        id: "K84".into(),
        name: "K84".into(),
        start_date: "2026-01-01".into(),
        snapshot_date: "2026-02-28".into(),
        as_known_on_date: Some("2026-02-15".into()),
        principal_cents: 1_000_000,
        annual_rate_bps: 1200,
        annual_rate_pct: Some(12.0),
        term_months: 24,
        billing_model: BillingModel::DailySimpleInterest,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfUp,
        ..Default::default()
    };
    let mut p_plain = dep("P1", "2026-02-01", 47_073);
    p_plain.entered_date = Some("2026-02-01".into());
    let mut p_ret = p_plain.clone();
    p_ret.returned_date = Some("2026-02-20".into());

    let mut l_plain = base.clone();
    l_plain.deposits = vec![p_plain.clone()];
    let mut l_ret = base.clone();
    l_ret.deposits = vec![p_ret];
    let r_plain = evaluate_servicing_loan(&l_plain).unwrap();
    let r_ret = evaluate_servicing_loan(&l_ret).unwrap();
    // On 02-15, the 02-20 return wasn't known yet -> identical to never returned!
    assert_eq!(r_ret.summary.remaining_principal_cents, r_plain.summary.remaining_principal_cents);
    assert_eq!(r_ret.summary.total_past_due_cents, r_plain.summary.total_past_due_cents);

    // Fee waived on 02-20 not known on 02-15 -> identical to never waived!
    let f_plain = ServicingDatedFee {
        id: "F1".into(),
        effective_date: "2026-02-10".into(),
        entered_date: Some("2026-02-10".into()),
        amount_cents: 1500,
        kind: DatedFeeKind::Late,
        ..Default::default()
    };
    let mut f_waived = f_plain.clone();
    f_waived.waived_date = Some("2026-02-20".into());
    base.deposits = vec![p_plain];
    let mut lf1 = base.clone();
    lf1.fees = vec![f_plain];
    let mut lf2 = base.clone();
    lf2.fees = vec![f_waived];
    assert_eq!(
        evaluate_servicing_loan(&lf1).unwrap().summary.unpaid_fees_cents,
        evaluate_servicing_loan(&lf2).unwrap().summary.unpaid_fees_cents
    );
}

#[test]
fn issue_86_and_87_40_year_limits_and_frequency_aware_rules() {
    // #86: Exact 40-year limits succeed, +1 fails closed for every frequency
    for (freq, limit) in [
        (PaymentFrequency::Monthly, 480u32),
        (PaymentFrequency::SemiMonthly, 960u32),
        (PaymentFrequency::BiWeekly, 1040u32),
        (PaymentFrequency::Weekly, 2080u32),
    ] {
        let mut ok_l = base_12k_18pct(BillingModel::DailySimpleInterest);
        ok_l.contract_payment_cents = None;
        ok_l.payment_frequency = freq;
        ok_l.term_months = limit - 12;
        ok_l.snapshot_date = "2026-01-15".into();
        ok_l.changes = vec![ServicingChange::Term {
            id: "T1".into(),
            effective_date: "2026-01-15".into(),
            entered_date: None,
            add_payments: 12,
            payment: TermChangePaymentRule::Keep,
            first_due_date: None,
        }];
        let r = evaluate_servicing_loan(&ok_l).unwrap();
        assert_eq!(r.bills.len(), limit as usize, "freq={:?}", freq);

        let mut bad_l = ok_l.clone();
        bad_l.changes = vec![ServicingChange::Term {
            id: "T2".into(),
            effective_date: "2026-01-15".into(),
            entered_date: None,
            add_payments: 13,
            payment: TermChangePaymentRule::Keep,
            first_due_date: None,
        }];
        assert!(evaluate_servicing_loan(&bad_l).is_err(), "freq={:?} should fail past limit", freq);
    }

    // #87 Part 1: Extra $1,000 one day after 3rd due date goes 100% to principal under default window for all 4 frequencies
    for (freq, term) in [
        (PaymentFrequency::Monthly, 24),
        (PaymentFrequency::SemiMonthly, 48),
        (PaymentFrequency::BiWeekly, 52),
        (PaymentFrequency::Weekly, 104),
    ] {
        let mut l = ServicingLoanInput {
            id: "W87".into(),
            name: "W87".into(),
            start_date: "2026-01-05".into(),
            snapshot_date: "2026-06-30".into(),
            principal_cents: 1_000_000,
            annual_rate_bps: 1200,
            annual_rate_pct: Some(12.0),
            term_months: term,
            payment_frequency: freq,
            billing_model: BillingModel::MonthlyOnBalance,
            allocation_strategy: AllocationStrategy::Fifo,
            convention: DayCountConvention::Thirty360,
            rounding_mode: RoundingMode::RoundHalfUp,
            ..Default::default()
        };
        let init_bills = evaluate_servicing_loan(&l).unwrap().bills;
        let next_day = Ymd::parse(&init_bills[2].due_date).unwrap().add_days(1).to_iso();
        l.snapshot_date = next_day.clone();
        l.deposits = vec![
            dep("D1", &init_bills[0].due_date, init_bills[0].total_due_cents),
            dep("D2", &init_bills[1].due_date, init_bills[1].total_due_cents),
            dep("D3", &init_bills[2].due_date, init_bills[2].total_due_cents),
            dep("EXTRA", &next_day, 100_000),
        ];
        let tr = evaluate_servicing_loan(&l).unwrap().deposit_traces.pop().unwrap();
        assert_eq!(tr.allocated_interest_cents, 0, "freq={:?}", freq);
        assert_eq!(tr.allocated_principal_cents, 100_000, "freq={:?}", freq);
    }

    // #87 Part 2: Weekly THIRTY_360 at Feb 28 charges $5.00 (1 day), NOT $15.00 (3 days)!
    let mut wk = ServicingLoanInput {
        id: "WK30".into(),
        name: "WK30".into(),
        start_date: "2025-11-23".into(),
        snapshot_date: "2026-02-27".into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1800,
        annual_rate_pct: Some(18.0),
        term_months: 52,
        payment_frequency: PaymentFrequency::Weekly,
        billing_model: BillingModel::DailySimpleInterest,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfUp,
        ..Default::default()
    };
    let a27 = evaluate_servicing_loan(&wk).unwrap().summary.accrued_interest_to_snapshot_cents;
    wk.snapshot_date = "2026-02-28".into();
    let a28 = evaluate_servicing_loan(&wk).unwrap().summary.accrued_interest_to_snapshot_cents;
    assert_eq!(a28 - a27, 500, "Feb 28 should accrue 1 day ($5.00), not 3 days ($15.00)");
}

#[test]
fn issue_88_explain_loan_differences_all_new_causes_and_ranking() {
    let dates = [
        "2026-02-15",
        "2026-03-15",
        "2026-04-15",
        "2026-05-20",
        "2026-06-15",
        "2026-07-15",
        "2026-08-15",
        "2026-09-15",
    ];
    let mk_reported = |sim: &ServicingLoanInput| -> HashMap<String, Posting> {
        let rep = evaluate_servicing_loan(sim).unwrap();
        let mut bal = sim.principal_cents;
        let mut map = HashMap::new();
        for t in rep.deposit_traces {
            bal -= t.allocated_principal_cents;
            map.insert(
                t.deposit_id,
                Posting {
                    fees: (t.allocated_fees_cents as f64) / 100.0,
                    interest: (t.allocated_interest_cents as f64) / 100.0,
                    principal: (t.allocated_principal_cents as f64) / 100.0,
                    balance: (bal as f64) / 100.0,
                },
            );
        }
        map
    };
    let mut base_sim = base_12k_18pct(BillingModel::DailySimpleInterest);
    base_sim.convention = DayCountConvention::Actual365;
    base_sim.snapshot_date = "2026-09-15".into();
    base_sim.deposits = dates.iter().map(|d| dep(d, d, 43_383)).collect();

    let base_loan = Loan {
        id: "A".into(),
        loan_amount: 12_000.0,
        annual_rate_pct: Some(18.0),
        term: 36,
        start_date: "2026-01-15".into(),
        contract_payment_cents: Some(43_383),
        billing_model: Some(BillingModel::DailySimpleInterest),
        convention: Some(DayCountConvention::Actual365),
        rounding_mode: Some(RoundingMode::RoundHalfUp),
        payments: dates
            .iter()
            .map(|d| LoanPayment {
                id: (*d).into(),
                date: (*d).into(),
                amount: 433.83,
                principal_only: false,
            })
            .collect(),
        ..Default::default()
    };

    // 1. 30/360 by days wins over 1/12 monthly (explains 7 of 7 later payments!)
    let mut s30 = base_sim.clone();
    s30.convention = DayCountConvention::Thirty360;
    let e30 = explain_loan_differences(
        &LoanCase { loan: base_loan.clone(), reported: mk_reported(&s30), seed: None },
        "2026-09-15",
    )
    .unwrap();
    assert_eq!(e30.primary_cause.as_deref(), Some("DAY_COUNT"));
    assert!(e30.differences[0].causes[0].detail.contains("Thirty360"));
    assert_eq!(e30.differences[0].causes[0].later_payments_explained, 7);

    // 2. Wrong rate 18.5% instead of 18%
    let mut s_rate = base_sim.clone();
    s_rate.annual_rate_bps = 1850;
    s_rate.annual_rate_pct = Some(18.5);
    let e_rate = explain_loan_differences(
        &LoanCase { loan: base_loan.clone(), reported: mk_reported(&s_rate), seed: None },
        "2026-09-15",
    )
    .unwrap();
    assert_eq!(e_rate.primary_cause.as_deref(), Some("WRONG_RATE"));
    assert_eq!(e_rate.differences[0].causes[0].later_payments_explained, 7);

    // 3. First payment credited 10 days late
    let mut s_late = base_sim.clone();
    s_late.deposits[0].effective_date = "2026-02-25".into();
    let e_late = explain_loan_differences(
        &LoanCase { loan: base_loan.clone(), reported: mk_reported(&s_late), seed: None },
        "2026-09-15",
    )
    .unwrap();
    assert_eq!(e_late.primary_cause.as_deref(), Some("PAYMENT_DATE"));
    assert!(e_late.differences[0].causes[0].detail.contains("10 days late"));

    // 4. Rate cut never made -> RATE_CHANGE_MISSED
    let mut loan_rc = base_loan.clone();
    loan_rc.rate_changes = vec![DsiRateSegment {
        effective_date: "2026-04-25".into(),
        annual_rate_bps: 1200,
        annual_rate_pct: Some(12.0),
    }];
    let e_missed = explain_loan_differences(
        &LoanCase { loan: loan_rc.clone(), reported: mk_reported(&base_sim), seed: None },
        "2026-09-15",
    )
    .unwrap();
    assert_eq!(e_missed.primary_cause.as_deref(), Some("RATE_CHANGE_MISSED"));

    // 5. Rate cut made 12 days late -> RATE_CHANGE_DATE
    let mut s_rc_late = base_sim.clone();
    s_rc_late.rate_overrides = vec![twinpencils_core::servicing::ServicingRateOverride {
        effective_date: "2026-05-07".into(),
        annual_rate_bps: 1200,
        annual_rate_pct: Some(12.0),
        ..Default::default()
    }];
    let e_rc_late = explain_loan_differences(
        &LoanCase { loan: loan_rc, reported: mk_reported(&s_rc_late), seed: None },
        "2026-09-15",
    )
    .unwrap();
    assert_eq!(e_rc_late.primary_cause.as_deref(), Some("RATE_CHANGE_DATE"));
    assert!(e_rc_late.differences[0].causes[0].detail.contains("12 days late"));
}

#[test]
fn issue_89_month_end_totals_exact_table_and_telescoping_invariants() {
    let mut loan = base_12k_18pct(BillingModel::DailySimpleInterest);
    let mut p_mar = dep("2026-03-15", "2026-03-15", 43_383);
    p_mar.returned_date = Some("2026-03-17".into());
    p_mar.return_entered_date = Some("2026-04-03".into());
    loan.deposits = vec![
        dep("2026-02-15", "2026-02-15", 43_383),
        p_mar,
        dep("2026-04-15", "2026-04-15", 43_383),
    ];

    let mar = month_end_totals(&MonthEndTotalsInput {
        loan: loan.clone(),
        from: "2026-03-01".into(),
        through: "2026-03-31".into(),
        entered_through: None,
    })
    .unwrap();
    assert_eq!(mar.principal.opening_cents, 1_174_617);
    assert_eq!(mar.principal.closing_cents, 1_148_853);
    assert_eq!(mar.principal.activity.paid_cents, 25_764);
    assert_eq!(mar.interest.opening_cents, 7_635);
    assert_eq!(mar.interest.closing_cents, 8_616);
    assert_eq!(mar.interest.activity.charged_cents, 18_600);
    assert_eq!(mar.interest.activity.paid_cents, 17_619);

    let apr = month_end_totals(&MonthEndTotalsInput {
        loan: loan.clone(),
        from: "2026-04-01".into(),
        through: "2026-04-30".into(),
        entered_through: None,
    })
    .unwrap();
    // Rule 2: April opening == March closing exactly!
    assert_eq!(apr.principal.opening_cents, mar.principal.closing_cents);
    assert_eq!(apr.interest.opening_cents, mar.interest.closing_cents);
    // Corrections to closed March booked cleanly in April's corrections bucket!
    assert_eq!(apr.principal.corrections.paid_cents, -25_764);
    assert_eq!(apr.interest.corrections.charged_cents, 194);
    assert_eq!(apr.interest.corrections.paid_cents, -17_619);
    // April's own activity!
    assert_eq!(apr.principal.activity.paid_cents, 8_144);
    assert_eq!(apr.principal.closing_cents, 1_166_473);
    assert_eq!(apr.interest.activity.charged_cents, 17_559);
    assert_eq!(apr.interest.activity.paid_cents, 35_239);
    assert_eq!(apr.interest.closing_cents, 8_749);
    // Rule 1: opening + corrections + activity == closing to the exact cent!
    assert_eq!(
        apr.interest.opening_cents
            + apr.interest.corrections.net_change_cents
            + apr.interest.activity.net_change_cents,
        apr.interest.closing_cents
    );
    assert_eq!(
        apr.principal.opening_cents
            + apr.principal.corrections.net_change_cents
            + apr.principal.activity.net_change_cents,
        apr.principal.closing_cents
    );

    // Portfolio roll-up across 2 loans
    let port = month_end_portfolio_totals(&MonthEndPortfolioTotalsInput {
        loans: vec![serde_json::to_value(&loan).unwrap(), serde_json::to_value(&loan).unwrap()],
        from: "2026-04-01".into(),
        through: "2026-04-30".into(),
        entered_through: None,
    })
    .unwrap();
    assert_eq!(port.succeeded, 2);
    assert_eq!(port.principal.closing_cents, apr.principal.closing_cents * 2);
}

#[test]
fn issue_90_include_projection_and_portfolio_totals() {
    let mut l = base_12k_18pct(BillingModel::DailySimpleInterest);
    l.deposits = vec![dep("P1", "2026-02-15", 43_383), dep("P2", "2026-03-15", 43_383)];
    let full = evaluate_servicing_loan(&l).unwrap();

    let mut slim_in = l.clone();
    slim_in.include = Some(vec![
        ServicingReportSection::Summary,
        ServicingReportSection::Highlights,
    ]);
    let slim = evaluate_servicing_loan(&slim_in).unwrap();
    assert_eq!(slim.summary.remaining_principal_cents, full.summary.remaining_principal_cents);
    assert_eq!(slim.summary.payoff_quote_cents, full.summary.payoff_quote_cents);
    assert_eq!(slim.highlights.days_past_due, full.highlights.days_past_due);
    assert!(slim.bills.is_empty());
    assert!(slim.deposit_traces.is_empty());
    assert!(slim.markdown_explanation.is_empty());
    assert_eq!(slim.tila.payment_schedule.len(), 0);

    let mut l2 = l.clone();
    l2.id = format!("{}-2", l.id);
    let batch = evaluate_servicing_portfolio_with_options(
        &[l.clone(), l2],
        Some(&ServicingPortfolioOptions {
            include: Some(vec![ServicingReportSection::Summary]),
            certify: false,
        }),
    );
    assert_eq!(batch.succeeded, 2);
    assert_eq!(batch.totals.loan_count, 2);
    assert_eq!(
        batch.totals.remaining_principal_cents,
        full.summary.remaining_principal_cents * 2
    );
    assert_eq!(batch.totals.payoff_quote_cents, full.summary.payoff_quote_cents * 2);
}

#[test]
fn issue_91_first_due_date_and_semi_monthly_due_days() {
    let mut by_first = ServicingLoanInput {
        id: "K91".into(),
        name: "K91".into(),
        start_date: "2026-01-10".into(),
        snapshot_date: "2026-01-10".into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1200,
        annual_rate_pct: Some(12.0),
        term_months: 12,
        first_due_date: Some("2026-02-25".into()),
        billing_model: BillingModel::DailySimpleInterest,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::Actual365,
        rounding_mode: RoundingMode::RoundHalfUp,
        ..Default::default()
    };
    let mut by_ov = by_first.clone();
    by_ov.first_due_date = None;
    let fd = Ymd::new(2026, 2, 25).unwrap();
    by_ov.due_date_overrides = (0..12)
        .map(|k| ServicingDueDateOverride {
            period: k + 1,
            due_date: fd.add_months(k as i32, Some(25)).to_iso(),
            reason: String::new(),
        })
        .collect();
    let r1 = evaluate_servicing_loan(&by_first).unwrap();
    let r2 = evaluate_servicing_loan(&by_ov).unwrap();
    assert_eq!(r1.bills[0].total_due_cents, 89_259);
    assert_eq!(r1.bills.last().unwrap().total_due_cents, 89_261);
    assert_eq!(r1.bills.len(), r2.bills.len());
    for (a, b) in r1.bills.iter().zip(r2.bills.iter()) {
        assert_eq!(a.due_date, b.due_date);
        assert_eq!(a.total_due_cents, b.total_due_cents);
    }

    // Semi-monthly dueDays [15, 31] over leap February 2028
    by_first.start_date = "2028-01-10".into();
    by_first.snapshot_date = "2028-01-10".into();
    by_first.payment_frequency = PaymentFrequency::SemiMonthly;
    by_first.first_due_date = Some("2028-01-31".into());
    by_first.due_days = Some([15, 31]);
    let r_leap = evaluate_servicing_loan(&by_first).unwrap();
    let dates: Vec<&str> = r_leap.bills.iter().take(5).map(|b| b.due_date.as_str()).collect();
    assert_eq!(dates, vec!["2028-01-31", "2028-02-15", "2028-02-29", "2028-03-15", "2028-03-31"]);
}

#[test]
fn issue_92_late_fee_rule_exact_table_anti_pyramiding_and_returned_payment() {
    let mut l = base_12k_18pct(BillingModel::DailySimpleInterest);
    l.snapshot_date = "2026-06-30".into();
    l.deposits = vec![
        dep("D1", "2026-02-15", 43_383),
        dep("D2", "2026-03-25", 43_383), // last day of 10-day grace -> NO fee!
        dep("D3", "2026-04-28", 43_383), // 13 days late -> $21.69 on 04-26!
        dep("D4", "2026-05-15", 20_000), // $233.83 unpaid -> $15.00 min on 05-26!
        dep("D5", "2026-06-15", 66_766), // catches up on time -> NO fee!
    ];
    l.late_fee_rule = Some(ServicingLateFeeRule {
        grace_days: 10,
        extend_grace_to_business_day: false,
        calculation: ServicingLateFeeCalculation {
            mode: LateFeeCalcMode::PercentOfUnpaid,
            flat_cents: None,
            rate_bps: Some(500),
            rate_pct: Some(5.0),
            min_cents: Some(1500),
            max_cents: None,
        },
        max_occurrences_per_period: 1,
        anti_pyramiding: true,
        apply_to_loan: true,
        assess_on_skipped: false,
        assess_while_suspended: false,
        holiday_calendar: None,
        custom_holidays: Vec::new(),
    });
    let r = evaluate_servicing_loan(&l).unwrap();
    assert_eq!(r.late_fees.len(), 2);
    assert_eq!(r.late_fees[0].due_date, "2026-04-15");
    assert_eq!(r.late_fees[0].fee_date, "2026-04-26");
    assert_eq!(r.late_fees[0].expected_fee_cents, 2_169);
    assert_eq!(r.late_fees[0].status, "MATCHES");
    assert_eq!(r.late_fees[1].due_date, "2026-05-15");
    assert_eq!(r.late_fees[1].fee_date, "2026-05-26");
    assert_eq!(r.late_fees[1].expected_fee_cents, 1_500);
    assert_eq!(r.late_fees[1].status, "MATCHES");
    // Auto-applied late fees are collected by the loan ledger!
    assert_eq!(r.summary.total_paid_fees_cents + r.summary.unpaid_fees_cents, 3_669);
}

#[test]
fn issue_93_verify_loan_accepts_full_servicing_loan_input() {
    let mut sl = ServicingLoanInput {
        id: "V93".into(),
        name: "V93".into(),
        start_date: "2026-01-05".into(),
        snapshot_date: "2026-04-20".into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1200,
        annual_rate_pct: Some(12.0),
        term_months: 52,
        payment_frequency: PaymentFrequency::BiWeekly,
        interest_only_periods: 2,
        balloon_payment_cents: Some(200_000),
        rate_floor_bps: Some(500),
        origination_fee_cents: 10_000,
        billing_model: BillingModel::DailySimpleInterest,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::Actual365,
        rounding_mode: RoundingMode::RoundHalfUp,
        changes: vec![ServicingChange::Forgive {
            id: "F1".into(),
            effective_date: "2026-02-10".into(),
            entered_date: None,
            principal_cents: 0,
            interest_cents: 500,
            fees_cents: 0,
            forgive_remaining: false,
            reason: String::new(),
        }],
        deposits: vec![
            dep("P1", "2026-01-19", 4_603),
            dep("P2", "2026-02-02", 4_603),
            dep("P3", "2026-02-16", 20_000),
        ],
        ..Default::default()
    };
    let rep = evaluate_servicing_loan(&sl).unwrap();
    let posted: Vec<serde_json::Value> = rep
        .deposit_traces
        .iter()
        .map(|t| {
            json!({
                "depositId": t.deposit_id,
                "feesCents": t.allocated_fees_cents,
                "interestCents": t.allocated_interest_cents,
                "principalCents": t.allocated_principal_cents,
                "balanceCents": t.loan_principal_after_cents,
            })
        })
        .collect();
    let ok_case = json!({ "servicingLoan": sl, "posted": posted });
    let verified = verify_loan_value(&ok_case, "2026-04-20").unwrap();
    assert!(verified.first_difference.is_none());
    assert_eq!(verified.ending_balance_delta, 0.0);

    // Perturb P2 interest by 1 cent -> caught ONLY on P2!
    let mut bad_posted = posted;
    bad_posted[1]["interestCents"] = json!(bad_posted[1]["interestCents"].as_i64().unwrap() + 1);
    let bad_case = json!({ "servicingLoan": sl, "posted": bad_posted });
    let bad_v = verify_loan_value(&bad_case, "2026-04-20").unwrap();
    assert_eq!(bad_v.first_difference.as_ref().unwrap().id, "P2");
    assert_eq!(bad_v.rows.iter().filter(|r| !r.changes.is_empty()).count(), 1);
    let _ = explain_loan_differences_value(&bad_case, "2026-04-20").unwrap();
    sl.id = "V93-2".into();
}

#[test]
fn issue_94_split_between_owners_exact_running_total_and_reversal() {
    let mut l = base_12k_18pct(BillingModel::DailySimpleInterest);
    l.contract_payment_cents = None;
    l.snapshot_date = "2026-01-15".into();
    let bills = evaluate_servicing_loan(&l).unwrap().bills;
    let flows: Vec<OwnerSplitCashFlow> = bills
        .iter()
        .map(|b| OwnerSplitCashFlow {
            deposit_id: b.due_date.clone(),
            effective_date: b.due_date.clone(),
            fees_cents: 0,
            interest_cents: b.scheduled_interest_cents,
            principal_cents: b.scheduled_principal_cents,
            principal_before_cents: Some(b.opening_balance_cents),
            days_in_period: Some(30),
        })
        .collect();

    let res = split_between_owners(&SplitBetweenOwnersInput {
        report: None,
        payments: flows.clone(),
        owners: vec![
            OwnerShareSpec { id: "A".into(), share_bps: 6000, from: None, until: None },
            OwnerShareSpec { id: "B".into(), share_bps: 3500, from: None, until: None },
            OwnerShareSpec { id: "C".into(), share_bps: 500, from: None, until: None },
        ],
        servicing_fee_annual_bps: None,
        servicing_fee_annual_pct: None,
        servicing_fee_year_days: None,
        servicing_fee_convention: None,
        late_fees_to: twinpencils_core::servicing::OwnerSplitFeesRecipient::Owners,
        rounding_mode: Some(RoundingMode::RoundHalfUp),
    })
    .unwrap();
    // Exact #94 table: 2026-04-15 interest $172.33 -> 10340 + 6031 + 862 = 17233!
    let p3 = res.payments.iter().find(|p| p.effective_date == "2026-04-15").unwrap();
    assert_eq!(p3.net_interest_cents, 17_233);
    assert_eq!(
        p3.shares.iter().map(|s| s.interest_cents).collect::<Vec<_>>(),
        vec![10_340, 6_031, 862]
    );
    // Exact #94 36-payment total: $3,617.79 -> 217067 + 126623 + 18089 = 361779!
    assert_eq!(
        res.owner_totals.iter().map(|o| o.interest_cents).collect::<Vec<_>>(),
        vec![217_067, 126_623, 18_089]
    );
    assert_eq!(res.owner_totals.iter().map(|o| o.interest_cents).sum::<i64>(), 361_779);

    // Reversal takes back exact cents received by every owner!
    let mut rev_flows = vec![flows[0].clone(), flows[1].clone(), flows[2].clone()];
    let mut rev = flows[2].clone();
    rev.deposit_id = "REV".into();
    rev.interest_cents = -rev.interest_cents;
    rev.principal_cents = -rev.principal_cents;
    rev_flows.push(rev);
    let rev_res = split_between_owners(&SplitBetweenOwnersInput {
        report: None,
        payments: rev_flows,
        owners: vec![
            OwnerShareSpec { id: "A".into(), share_bps: 6000, from: None, until: None },
            OwnerShareSpec { id: "B".into(), share_bps: 3500, from: None, until: None },
            OwnerShareSpec { id: "C".into(), share_bps: 500, from: None, until: None },
        ],
        servicing_fee_annual_bps: None,
        servicing_fee_annual_pct: None,
        servicing_fee_year_days: None,
        servicing_fee_convention: None,
        late_fees_to: twinpencils_core::servicing::OwnerSplitFeesRecipient::Owners,
        rounding_mode: Some(RoundingMode::RoundHalfUp),
    })
    .unwrap();
    for k in 0..3 {
        assert_eq!(
            rev_res.payments[3].shares[k].interest_cents,
            -rev_res.payments[2].shares[k].interest_cents
        );
    }
}

#[test]
fn issue_96_add_to_principal_and_set_aside_exact_table_and_handoff() {
    for bm in [BillingModel::DailySimpleInterest, BillingModel::MonthlyOnBalance] {
        let mut base = base_12k_18pct(bm);
        base.snapshot_date = "2026-07-15".into();
        base.deposits = vec![
            dep("P1", "2026-02-15", 43_383),
            dep("P2", "2026-03-15", 43_383),
        ];
        // MOB rounds each monthly bill independently ($172.33 * 4 = $689.32 vs DSI continuous $689.31)
        let mob_delta = if bm == BillingModel::MonthlyOnBalance { 1 } else { 0 };
        let r0 = evaluate_servicing_loan(&base).unwrap();
        assert_eq!(r0.summary.remaining_principal_cents, 1_148_853, "bm={:?}", bm);
        assert_eq!(r0.summary.accrued_interest_to_snapshot_cents, 68_931 + mob_delta, "bm={:?}", bm);
        assert_eq!(r0.summary.payoff_quote_cents, 1_217_784 + mob_delta, "bm={:?}", bm);

        let mut cap = base.clone();
        cap.changes = vec![ServicingChange::AddToPrincipal {
            id: "CAP1".into(),
            effective_date: "2026-06-15".into(),
            entered_date: None,
            interest_cents: Some(AddToPrincipalAmount::All),
            fees_cents: None,
            reason: String::new(),
        }];
        let r_cap = evaluate_servicing_loan(&cap).unwrap();
        assert_eq!(r_cap.summary.remaining_principal_cents, 1_200_551 + mob_delta, "bm={:?}", bm);
        assert_eq!(r_cap.summary.accrued_interest_to_snapshot_cents, 18_008, "bm={:?}", bm);
        assert_eq!(r_cap.summary.payoff_quote_cents, 1_218_559 + mob_delta, "bm={:?}", bm);

        // Payoff on the capitalization effective date itself is invariant!
        let mut base_day = base.clone();
        base_day.snapshot_date = "2026-06-15".into();
        let mut cap_day = cap.clone();
        cap_day.snapshot_date = "2026-06-15".into();
        assert_eq!(
            evaluate_servicing_loan(&base_day).unwrap().summary.payoff_quote_cents,
            evaluate_servicing_loan(&cap_day).unwrap().summary.payoff_quote_cents,
            "bm={:?} payoff on effective date invariant",
            bm
        );

        let mut sa = base.clone();
        sa.changes = vec![ServicingChange::SetAside {
            id: "SA1".into(),
            effective_date: "2026-06-15".into(),
            entered_date: None,
            principal_cents: 200_000,
            interest_cents: 0,
            due_on: SetAsideDueOn::LastBill,
            reason: String::new(),
        }];
        let r_sa = evaluate_servicing_loan(&sa).unwrap();
        assert_eq!(r_sa.summary.remaining_principal_cents, 948_853, "bm={:?}", bm);
        assert_eq!(r_sa.summary.accrued_interest_to_snapshot_cents, 65_931 + mob_delta, "bm={:?}", bm);
        assert_eq!(r_sa.summary.set_aside_cents, 200_000, "bm={:?}", bm);
        assert_eq!(r_sa.summary.payoff_quote_cents, 1_214_784 + mob_delta, "bm={:?}", bm);
        assert_eq!(r_sa.closing_snapshot.set_aside_cents, 200_000, "bm={:?}", bm);
    }
}

#[test]
fn issue_97_dynamic_interest_only_bills_and_recalculate_after_io() {
    let mut deps = vec![
        dep("P1", "2026-02-15", 20_000),
        dep("P2", "2026-03-15", 20_000),
        ServicingDeposit {
            id: "CURT".into(),
            effective_date: "2026-03-15".into(),
            amount_cents: 1_000_000,
            active: true,
            apply_to: vec!["PRINCIPAL".into()],
            ..Default::default()
        },
    ];
    for m in ["04", "05", "06", "07", "08", "09", "10", "11", "12"] {
        deps.push(dep(&format!("P{}", m), &format!("2026-{}-15", m), 10_000));
    }
    for bm in [BillingModel::DailySimpleInterest, BillingModel::MonthlyOnBalance] {
        for snap in ["2026-04-16", "2026-08-16", "2026-12-16"] {
            let l = ServicingLoanInput {
                id: "IO97".into(),
                name: "IO97".into(),
                start_date: "2026-01-15".into(),
                snapshot_date: snap.into(),
                principal_cents: 2_000_000,
                annual_rate_bps: 1200,
                annual_rate_pct: Some(12.0),
                term_months: 48,
                interest_only_periods: 12,
                billing_model: bm,
                allocation_strategy: AllocationStrategy::Fifo,
                convention: DayCountConvention::Thirty360,
                rounding_mode: RoundingMode::RoundHalfUp,
                deposits: deps.iter().filter(|d| d.effective_date.as_str() <= snap).cloned().collect(),
                recalculate_after_interest_only: true,
                ..Default::default()
            };
            let r = evaluate_servicing_loan(&l).unwrap();
            assert_eq!(r.summary.total_past_due_cents, 0, "bm={:?} snap={}", bm, snap);
            assert_eq!(r.highlights.days_past_due, 0, "bm={:?} snap={}", bm, snap);
            assert_eq!(r.bills[2].total_due_cents, 10_000, "bm={:?} snap={}", bm, snap);
        }
    }
}

#[test]
fn issue_98_same_day_changes_combine_order_independently() {
    let due = ["2026-02-15", "2026-03-15", "2026-04-15", "2026-05-15", "2026-06-15", "2026-07-15"];
    let base = ServicingLoanInput {
        id: "C98".into(),
        name: "C98".into(),
        start_date: "2026-01-15".into(),
        snapshot_date: "2026-07-17".into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 2400,
        annual_rate_pct: Some(24.0),
        term_months: 12,
        contract_payment_cents: Some(94_560),
        billing_model: BillingModel::DailySimpleInterest,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfUp,
        deposits: due.iter().map(|d| dep(d, d, 94_560)).collect(),
        ..Default::default()
    };

    let rate = ServicingChange::Rate {
        id: "R".into(),
        effective_date: "2026-07-17".into(),
        entered_date: None,
        annual_rate_bps: 1200,
        annual_rate_pct: Some(12.0),
        until: None,
        payment: RateChangePaymentRule::Recalculate,
        first_due_date: None,
        ignore_floor: false,
        ignore_cap: false,
    };
    let term = ServicingChange::Term {
        id: "T".into(),
        effective_date: "2026-07-17".into(),
        entered_date: None,
        add_payments: 6,
        payment: TermChangePaymentRule::Recalculate,
        first_due_date: None,
    };

    // Order-independent RATE + TERM on same day -> 12 equal payments of $470.91!
    let mut a = base.clone();
    a.changes = vec![rate.clone(), term.clone()];
    let mut b = base.clone();
    b.changes = vec![term, rate.clone()];
    let ra = evaluate_servicing_loan(&a).unwrap();
    let rb = evaluate_servicing_loan(&b).unwrap();
    let fut_a: Vec<i64> = ra.bills.iter().filter(|x| x.due_date.as_str() > "2026-07-17").map(|x| x.total_due_cents).collect();
    let fut_b: Vec<i64> = rb.bills.iter().filter(|x| x.due_date.as_str() > "2026-07-17").map(|x| x.total_due_cents).collect();
    assert_eq!(fut_a, fut_b);
    assert_eq!(fut_a.len(), 12);
    assert_eq!(fut_a[0], 47_091);
    assert_eq!(fut_a[10], 47_091);
    assert_eq!(certify_servicing_loan(&a).unwrap().status, "CERTIFIED");

    // RE_AGE + RATE cut -> 8 payments of $941.73; RE_AGE + TERM (+6) -> 14 payments of $594.62 (#98 table)
    let mut re_rate = base.clone();
    re_rate.deposits.truncate(4);
    re_rate.changes = vec![
        ServicingChange::ReAge {
            id: "RE".into(),
            effective_date: "2026-07-17".into(),
            entered_date: None,
            move_missed_to_end: true,
            reason: String::new(),
        },
        rate.clone(),
    ];
    let fut_rr: Vec<i64> = evaluate_servicing_loan(&re_rate)
        .unwrap()
        .bills
        .iter()
        .filter(|x| x.due_date.as_str() > "2026-07-17")
        .map(|x| x.total_due_cents)
        .collect();
    assert_eq!(fut_rr.len(), 8);
    assert_eq!(fut_rr[0], 94_173);
    assert_eq!(fut_rr[6], 94_173);

    let mut re_term = base.clone();
    re_term.deposits.truncate(4);
    re_term.changes = vec![
        ServicingChange::ReAge {
            id: "RE".into(),
            effective_date: "2026-07-17".into(),
            entered_date: None,
            move_missed_to_end: true,
            reason: String::new(),
        },
        ServicingChange::Term {
            id: "T".into(),
            effective_date: "2026-07-17".into(),
            entered_date: None,
            add_payments: 6,
            payment: TermChangePaymentRule::Recalculate,
            first_due_date: None,
        },
    ];
    let fut_rt: Vec<i64> = evaluate_servicing_loan(&re_term)
        .unwrap()
        .bills
        .iter()
        .filter(|x| x.due_date.as_str() > "2026-07-17")
        .map(|x| x.total_due_cents)
        .collect();
    assert_eq!(fut_rt.len(), 14);
    assert_eq!(fut_rt[0], 59_462);
    assert_eq!(fut_rt[12], 59_462);

    // RE_AGE + $280 balance mod -> remainder lands ONLY on the new last bill, NOT old bill #12!
    let mut re = base.clone();
    re.deposits.truncate(4);
    re.changes = vec![ServicingChange::ReAge {
        id: "RE".into(),
        effective_date: "2026-07-17".into(),
        entered_date: None,
        move_missed_to_end: true,
        reason: String::new(),
    }];
    re.balance_modifications = vec![ServicingBalanceMod {
        id: "BM".into(),
        effective_date: "2026-07-17".into(),
        entered_date: None,
        amount_cents: 28_000,
        reason: String::new(),
        planned_at_origination: false,
    }];
    let r_re = evaluate_servicing_loan(&re).unwrap();
    let fut_re: Vec<i64> = r_re.bills.iter().filter(|x| x.due_date.as_str() > "2026-07-17").map(|x| x.total_due_cents).collect();
    assert_eq!(fut_re.len(), 8);
    for &c in &fut_re[..7] {
        assert_eq!(c, 94_560, "intermediate bill should stay $945.60, got {:?}", fut_re);
    }
}

#[test]
fn issue_99_modify_change_three_examples_and_find_modification_terms() {
    let due = ["2026-02-15", "2026-03-15", "2026-04-15", "2026-05-15", "2026-06-15", "2026-07-15"];

    // Example 1: 6 paid, modified 2026-07-16 -> 9%, 42 payments from 2026-08-15
    let mut m1 = base_12k_18pct(BillingModel::DailySimpleInterest);
    m1.snapshot_date = "2026-07-16".into();
    m1.deposits = due.iter().map(|d| dep(d, d, 43_383)).collect();
    m1.changes = vec![ServicingChange::Modify {
        id: "M1".into(),
        effective_date: "2026-07-16".into(),
        entered_date: Some("2026-07-18".into()),
        first_due_date: "2026-08-15".into(),
        annual_rate_bps: None,
        annual_rate_pct: Some(9.0),
        payments: Some(42),
        payment_cents: None,
        unpaid_interest: ModifyUnpaidInterestRule::Keep,
        past_due_bills: ModifyPastDueBillsRule::Clear,
        set_aside_cents: None,
        reason: String::new(),
        ignore_floor: false,
        ignore_cap: false,
    }];
    let r1 = evaluate_servicing_loan(&m1).unwrap();
    assert_eq!(r1.modifications.len(), 1);
    assert_eq!(r1.modifications[0].new_principal_cents, 1_041_875);
    assert_eq!(r1.modifications[0].payment_cents, 29_018);
    assert_eq!(r1.modifications[0].payments, 42);
    assert_eq!(r1.modifications[0].last_due_date, "2030-01-15");
    assert_eq!(r1.modifications[0].last_payment_cents, 29_006);
    assert_eq!(r1.modifications[0].total_remaining_interest_cents, 176_869);

    // asKnownOnDate before enteredDate hides MODIFY cleanly!
    let mut m1_before = m1.clone();
    m1_before.as_known_on_date = Some("2026-07-17".into());
    assert!(evaluate_servicing_loan(&m1_before).unwrap().modifications.is_empty());

    // Example 2: 4 paid, modified 2026-07-20 -> 12%, add unpaid interest ($356.25), 36 payments from 2026-09-15
    let mut m2 = base_12k_18pct(BillingModel::DailySimpleInterest);
    m2.snapshot_date = "2026-07-20".into();
    m2.deposits = due[..4].iter().map(|d| dep(d, d, 43_383)).collect();
    m2.changes = vec![ServicingChange::Modify {
        id: "M2".into(),
        effective_date: "2026-07-20".into(),
        entered_date: None,
        first_due_date: "2026-09-15".into(),
        annual_rate_bps: None,
        annual_rate_pct: Some(12.0),
        payments: Some(36),
        payment_cents: None,
        unpaid_interest: ModifyUnpaidInterestRule::AddToPrincipal,
        past_due_bills: ModifyPastDueBillsRule::Clear,
        set_aside_cents: None,
        reason: String::new(),
        ignore_floor: false,
        ignore_cap: false,
    }];
    let r2 = evaluate_servicing_loan(&m2).unwrap();
    assert_eq!(r2.modifications[0].new_principal_cents, 1_131_786);
    assert_eq!(r2.modifications[0].payment_cents, 37_902);
    assert_eq!(r2.modifications[0].payments, 36);
    assert_eq!(r2.modifications[0].last_due_date, "2029-08-15");
    assert_eq!(r2.modifications[0].last_payment_cents, 37_889);
    assert_eq!(r2.modifications[0].total_remaining_interest_cents, 232_673);

    // Example 3: paymentCents = $300.00 only -> solves 49 payments, last 2030-09-15 $31.01
    let mut m3 = m2.clone();
    m3.changes = vec![ServicingChange::Modify {
        id: "M3".into(),
        effective_date: "2026-07-20".into(),
        entered_date: None,
        first_due_date: "2026-09-15".into(),
        annual_rate_bps: None,
        annual_rate_pct: Some(12.0),
        payments: None,
        payment_cents: Some(30_000),
        unpaid_interest: ModifyUnpaidInterestRule::AddToPrincipal,
        past_due_bills: ModifyPastDueBillsRule::Clear,
        set_aside_cents: None,
        reason: String::new(),
        ignore_floor: false,
        ignore_cap: false,
    }];
    let r3 = evaluate_servicing_loan(&m3).unwrap();
    assert_eq!(r3.modifications[0].payments, 49);
    assert_eq!(r3.modifications[0].last_due_date, "2030-09-15");
    assert_eq!(r3.modifications[0].last_payment_cents, 3_101);
    assert_eq!(r3.modifications[0].total_remaining_interest_cents, 311_315);

    // Nice-to-have: find_modification_terms waterfall (rate -> term -> set-aside)
    let mut base_hardship = base_12k_18pct(BillingModel::DailySimpleInterest);
    base_hardship.deposits = due[..4].iter().map(|d| dep(d, d, 43_383)).collect();
    let solved = find_modification_terms(&FindModificationTermsInput {
        loan: base_hardship,
        effective_date: "2026-07-20".into(),
        first_due_date: "2026-09-15".into(),
        target_payment_cents: 25_000,
        min_annual_rate_pct: Some(6.0),
        max_added_payments: Some(24),
        max_total_payments: None,
        max_set_aside_cents: Some(400_000),
        unpaid_interest: ModifyUnpaidInterestRule::AddToPrincipal,
        past_due_bills: ModifyPastDueBillsRule::Clear,
        rate_step_bps: Some(1),
    })
    .unwrap();
    assert!(solved.reached_target);
    assert!(solved.achieved_payment_cents <= 25_000);
}

#[test]
fn issue_102_invalid_input_errors_and_unused_input_warnings() {
    let base = ServicingLoanInput {
        id: "L102".into(),
        name: "L102".into(),
        start_date: "2025-01-15".into(),
        snapshot_date: "2025-07-31".into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1200,
        annual_rate_pct: Some(12.0),
        term_months: 24,
        billing_model: BillingModel::DailySimpleInterest,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::Actual365,
        rounding_mode: RoundingMode::RoundHalfUp,
        deposits: ["2025-02-15", "2025-03-15", "2025-04-15", "2025-05-15", "2025-07-15"]
            .iter()
            .enumerate()
            .map(|(i, d)| dep(&format!("P{}", i + 1), d, 47_073))
            .collect(),
        ..Default::default()
    };

    // 1. Skip dated 1 day off (June 16) -> ERROR naming the 2 nearest due dates!
    let mut bad_skip = base.clone();
    bad_skip.changes = vec![ServicingChange::Skip {
        id: "S1".into(),
        effective_date: "2025-06-10".into(),
        entered_date: None,
        due_date: "2025-06-16".into(),
        interest: SkipInterestRule::NextPayments,
        extend_term: true,
    }];
    let err = evaluate_servicing_loan(&bad_skip).unwrap_err();
    assert!(err.contains("2025-06-15"), "error should mention nearest due date: {}", err);

    // 2. Skip agreed after due date (June 20 for June 15) -> WARNING with how-to-enter hint + warningCount on cert!
    let mut late_skip = base.clone();
    late_skip.changes = vec![ServicingChange::Skip {
        id: "S1".into(),
        effective_date: "2025-06-20".into(),
        entered_date: None,
        due_date: "2025-06-15".into(),
        interest: SkipInterestRule::NextPayments,
        extend_term: true,
    }];
    let r_late = evaluate_servicing_loan(&late_skip).unwrap();
    assert_eq!(r_late.warnings.len(), 1);
    assert!(r_late.warnings[0].message.contains("enteredDate"));
    let cert = certify_servicing_loan(&late_skip).unwrap();
    assert_eq!(cert.warning_count, 1);

    // 3. Duplicate payment ID -> ERROR
    let mut dup = base.clone();
    let d_last = dup.deposits[4].clone();
    dup.deposits.push(d_last);
    assert!(evaluate_servicing_loan(&dup).unwrap_err().contains("Duplicate id"));

    // 4. snapshotDate before startDate -> ERROR
    let mut pre = base.clone();
    pre.snapshot_date = "2024-12-31".into();
    assert!(evaluate_servicing_loan(&pre).unwrap_err().contains("precedes"));
}

#[test]
fn issue_103_per_loan_json_isolation_in_portfolio_calls() {
    let good = |id: &str| {
        json!({
            "id": id, "name": id, "startDate": "2025-01-15", "snapshotDate": "2025-07-31",
            "principalCents": 1000000, "annualRatePct": 12, "termMonths": 24,
            "billingModel": "DAILY_SIMPLE_INTEREST", "allocationStrategy": "FIFO",
            "convention": "ACTUAL_365", "roundingMode": "ROUND_HALF_UP", "deposits": []
        })
    };
    for (label, bad_patch) in [
        ("rate as text", json!({"annualRatePct": "12"})),
        ("missing amountCents", json!({"deposits": [{"id": "P1", "effectiveDate": "2025-02-15"}]})),
        ("misspelled field", json!({"fee": []})),
    ] {
        let mut mid = good("L2");
        for (k, v) in bad_patch.as_object().unwrap() {
            mid.as_object_mut().unwrap().insert(k.clone(), v.clone());
        }
        let port = evaluate_servicing_portfolio_values(&[good("L1"), mid, good("L3")], None);
        assert_eq!(port.succeeded, 2, "{}", label);
        assert_eq!(port.failed, 1, "{}", label);
        let err_item = port
            .items
            .iter()
            .find_map(|i| match i {
                ServicingPortfolioItem::Error { loan_id, error } => Some((loan_id, error)),
                _ => None,
            })
            .unwrap();
        assert_eq!(err_item.0, "L2", "{}", label);
        assert!(err_item.1.contains("L2"), "{} error: {}", label, err_item.1);
    }

    // verifyPortfolio & explainPortfolioDifferences also isolate bad JSON cases
    let ok_case = json!({
        "loan": { "id": "OK1", "loanAmount": 1000, "annualInterestRate": 0.12, "term": 3, "startDate": "2024-01-01", "payments": [] },
        "reported": {}
    });
    let bad_case = json!({
        "loan": { "id": "BAD2", "loanAmount": "not-a-number", "annualInterestRate": 0.12, "term": 3, "startDate": "2024-01-01", "payments": [] },
        "reported": {}
    });
    let vp = verify_portfolio_values(&[ok_case.clone(), bad_case.clone()], "2024-02-01").unwrap();
    assert_eq!(vp.matched, 1);
    assert_eq!(vp.errors.len(), 1);
    assert_eq!(vp.errors[0].loan_id, "BAD2");
    let ep = explain_portfolio_differences_values(&[ok_case, bad_case], "2024-02-01").unwrap();
    assert_eq!(ep.loans.len(), 1);
    assert_eq!(ep.errors.len(), 1);
    assert_eq!(ep.errors[0].loan_id, "BAD2");
}

#[test]
fn issue_104_payment_timing_day_count_opm_holidays_and_sub_bp_rates() {
    // 1. Payment timing with convention = ACTUAL_365 in leap year 2028 -> matches 9649¢!
    let tin = TimingEvaluationInput {
        origination_date: "2028-03-01".into(),
        period_end_date: "2028-03-31".into(),
        payment_captured_at: "2028-03-10T18:30:00Z".into(),
        principal_cents: 1_000_000,
        payment_amount_cents: 40_000,
        annual_rate_bps: 1200,
        annual_rate_pct: None,
        cutoff_hour: 17,
        cutoff_minute: 0,
        accrual_start: AccrualStartConvention::Day0InclusiveHalfOpen,
        ledger_tz_offset_minutes: None,
        custom_holidays: vec![],
        convention: Some(DayCountConvention::Actual365),
        holiday_calendar: HolidayCalendar::FederalReserve,
    };
    let inf = infer_payment_timing_rule(&tin, 9649).unwrap();
    assert!(!inf.exact_matches.is_empty(), "Expected exact match for 9649¢ on ACTUAL_365: {}", inf.diagnosis);

    // 2. Federal Reserve vs OPM holiday calendar on Friday 2026-07-03 (July 4, 2026 is a Saturday!)
    let mut fed = tin.clone();
    fed.origination_date = "2026-07-01".into();
    fed.period_end_date = "2026-08-01".into();
    fed.payment_captured_at = "2026-07-03T12:00:00Z".into();
    fed.holiday_calendar = HolidayCalendar::FederalReserve;
    let r_fed = evaluate_payment_timing(&fed).unwrap();
    assert!(!r_fed.captured_date_is_holiday);

    let mut opm = fed.clone();
    opm.holiday_calendar = HolidayCalendar::FederalOfficeOpm;
    let r_opm = evaluate_payment_timing(&opm).unwrap();
    assert!(r_opm.captured_date_is_holiday);

    // 3. Sub-bp 11.987% across infer_rounding_policy, simulate_rounding_lifecycle, compare_calendars,
    //    calculate_payoff_quote, calculate_loan_schedule, evaluate_dsi_three_view, replay_fee_ledger, and bill.annualRatePct!
    let obs = [11_987i64, 11_543, 11_094, 10_640, 10_182, 9_720];
    let rnd_inf = infer_rounding_policy_with_rate_pct(1_200_000, 0, Some(11.987), 24, &obs).unwrap();
    assert!(
        rnd_inf.exact_matches.iter().any(|m| m.mode == RoundingMode::RoundHalfUp),
        "Expected exact ROUND_HALF_UP match at 11.987%: {}",
        rnd_inf.diagnosis
    );

    let sim = simulate_rounding_lifecycle(&RoundingSimulationInput {
        principal_cents: 1_200_000,
        annual_rate_bps: 0,
        annual_rate_pct: Some(11.987),
        term_months: 24,
        mode: RoundingMode::RoundHalfUp,
        residue_policy: ResiduePolicy::Swallowed,
        contract_payment_cents: None,
    })
    .unwrap();
    assert_eq!(sim.periods[0].billed_interest_cents, 11_987);

    let cal = compare_calendars_with_rate_pct(
        "2026-01-15",
        "2026-02-15",
        1_200_000,
        0,
        Some(11.987),
        RoundingMode::RoundHalfUp,
    )
    .unwrap();
    let row30 = cal.rows.iter().find(|r| r.convention == DayCountConvention::Thirty360).unwrap();
    assert_eq!(row30.interest_cents, 11_987);

    let po = calculate_payoff_quote_with_rate_pct(
        1_200_000,
        0,
        Some(11.987),
        "2026-01-15",
        "2026-02-15",
        DayCountConvention::Thirty360,
        RoundingMode::RoundHalfUp,
        0,
    )
    .unwrap();
    assert_eq!(po.accrued_interest_cents, 11_987);

    let sched = try_build_fixed_monthly_schedule_with_rate_pct(
        Ymd::new(2026, 1, 15).unwrap(),
        1_200_000,
        0,
        Some(11.987),
        24,
    )
    .unwrap();
    assert_eq!(sched.schedule[0].interest_cents, 11_987);

    let dsi3 = evaluate_dsi_three_view(&DsiReamortInput {
        start_date: "2026-01-15".into(),
        as_of_date: "2026-02-15".into(),
        principal_cents: 1_200_000,
        annual_rate_bps: 0,
        annual_rate_pct: Some(11.987),
        term_months: 24,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfUp,
        rate_changes: vec![],
        payments: vec![],
    })
    .unwrap();
    assert_eq!(dsi3.rows[0].orig_interest_cents, 11_987);

    let fl = replay_fee_ledger(&FeeLedgerInput {
        version: "fee-ledger.v1".into(),
        loan_id: "FL104".into(),
        as_of: "2026-02-01".into(),
        contract: FeeLedgerContract {
            start_date: "2026-01-01".into(),
            principal_cents: 1_200_000,
            annual_rate_bps: 0,
            annual_rate_pct: Some(11.987),
            term_months: 24,
            waterfall: "INTEREST_FEES_PRINCIPAL".into(),
            fee_rules: vec![],
        },
        events: vec![],
    });
    assert_eq!(fl["status"], "CALCULATED");

    // Bill carries exact annualRatePct = 11.987
    let mut b104 = base_12k_18pct(BillingModel::MonthlyOnBalance);
    b104.annual_rate_bps = 0;
    b104.annual_rate_pct = Some(11.987);
    b104.term_months = 24;
    b104.contract_payment_cents = Some(56_485);
    b104.snapshot_date = "2026-02-15".into();
    let rb = evaluate_servicing_loan(&b104).unwrap();
    assert_eq!(rb.bills[0].scheduled_interest_cents, 11_987);
    assert!((rb.bills[0].annual_rate_pct - 11.987).abs() < 1e-6);
}

#[test]
fn issue_95_behavioral_snapshot_regression_guard() {
    // Locks exact reference payoffs & totals across all 3 billing models so silent numeric drift is caught in CI (#95)
    let six_dates = ["2026-02-15", "2026-03-15", "2026-04-15", "2026-05-15", "2026-06-15", "2026-07-15"];
    let mut mob = base_12k_18pct(BillingModel::MonthlyOnBalance);
    mob.deposits = six_dates.iter().map(|d| dep(d, d, 43_383)).collect();
    assert_eq!(evaluate_servicing_loan(&mob).unwrap().summary.payoff_quote_cents, 1_044_480);

    let mut mob_rate = mob.clone();
    mob_rate.changes = vec![ServicingChange::Rate {
        id: "R".into(),
        effective_date: "2026-05-01".into(),
        entered_date: None,
        annual_rate_bps: 1400,
        annual_rate_pct: Some(14.0),
        until: None,
        payment: RateChangePaymentRule::Keep,
        first_due_date: None,
        ignore_floor: false,
        ignore_cap: false,
    }];
    assert_eq!(evaluate_servicing_loan(&mob_rate).unwrap().summary.payoff_quote_cents, 1_036_628);

    let mut mob_forg = mob.clone();
    mob_forg.changes = vec![ServicingChange::Forgive {
        id: "F".into(),
        effective_date: "2026-05-01".into(),
        entered_date: None,
        principal_cents: 0,
        interest_cents: 2000,
        fees_cents: 0,
        forgive_remaining: false,
        reason: String::new(),
    }];
    assert_eq!(evaluate_servicing_loan(&mob_forg).unwrap().summary.payoff_quote_cents, 1_042_415);
}
