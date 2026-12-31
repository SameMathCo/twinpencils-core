//! Regression tests for GitHub Issue #378:
//! SKIP after a hand-over when money for the skipped bill was already paid (in full or in part).

use twinpencils_core::calendar::DayCountConvention;
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{
    evaluate_servicing_loan, AllocationStrategy, BillingModel, PartialMonthRule,
    RegularPaymentCountRule, ServicingChange, ServicingDeposit, ServicingLoanInput,
    ServicingRateOverride, SkipInterestRule, UnusedDaysCredit,
};

fn dep(id: &str, date: &str, cents: i64) -> ServicingDeposit {
    ServicingDeposit {
        id: id.into(),
        effective_date: date.into(),
        amount_cents: cents,
        ..Default::default()
    }
}

fn skip_change(id: &str, eff: &str, due: &str, interest: SkipInterestRule) -> ServicingChange {
    ServicingChange::Skip {
        id: id.into(),
        effective_date: eff.into(),
        entered_date: None,
        due_date: due.into(),
        interest,
        extend_term: true,
    }
}

fn change_eff(c: &ServicingChange) -> &str {
    match c {
        ServicingChange::Skip { effective_date, .. } => effective_date.as_str(),
        _ => "",
    }
}

fn base_loan(
    model: BillingModel,
    interest: SkipInterestRule,
    deposits: Vec<ServicingDeposit>,
) -> ServicingLoanInput {
    ServicingLoanInput {
        id: "I378".into(),
        name: "I378".into(),
        start_date: "2026-01-01".into(),
        snapshot_date: "2026-05-10".into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1200,
        term_months: 12,
        billing_model: model,
        convention: DayCountConvention::Thirty360,
        allocation_strategy: AllocationStrategy::Fifo,
        rounding_mode: RoundingMode::RoundHalfUp,
        deposits,
        changes: vec![skip_change("S", "2026-04-26", "2026-05-01", interest)],
        ..Default::default()
    }
}

fn up_to(loan: &ServicingLoanInput, day: &str) -> ServicingLoanInput {
    let mut out = loan.clone();
    out.snapshot_date = day.into();
    out.deposits.retain(|d| d.effective_date.as_str() <= day);
    out.changes.retain(|c| change_eff(c) <= day);
    out.rate_overrides
        .retain(|r| r.effective_date.as_str() <= day);
    out
}

fn hand_over(loan: &ServicingLoanInput, days: &[&str]) -> ServicingLoanInput {
    let mut cur = loan.clone();
    for &day in days {
        let rep = evaluate_servicing_loan(&up_to(&cur, day)).expect("handoff eval");
        cur.opening = Some(rep.closing_snapshot);
        cur.deposits.retain(|d| d.effective_date.as_str() > day);
        cur.changes.retain(|c| change_eff(c) > day);
        cur.rate_overrides
            .retain(|r| r.effective_date.as_str() > day);
    }
    cur
}

fn next_bill_rem(rep: &twinpencils_core::servicing::ServicingEvaluationReport, day: &str) -> i64 {
    rep.bills
        .iter()
        .find(|b| b.due_date.as_str() > day && b.remaining_due_cents > 0)
        .map_or(0, |b| b.remaining_due_cents)
}

fn assert_parity(loan: &ServicingLoanInput, handed: &ServicingLoanInput, day: &str, label: &str) {
    let mut one_in = up_to(loan, day);
    one_in.certify = true;
    let mut ho_in = up_to(handed, day);
    ho_in.certify = true;
    let one = evaluate_servicing_loan(&one_in).expect("single run");
    let ho = evaluate_servicing_loan(&ho_in).expect("handed over run");
    assert_eq!(
        ho.summary.payoff_quote_cents, one.summary.payoff_quote_cents,
        "{label} payoff mismatch on {day}"
    );
    assert_eq!(
        ho.summary.total_past_due_cents, one.summary.total_past_due_cents,
        "{label} past due mismatch on {day}"
    );
    assert_eq!(
        ho.highlights.days_past_due, one.highlights.days_past_due,
        "{label} dpd mismatch on {day}"
    );
    assert_eq!(
        next_bill_rem(&ho, day),
        next_bill_rem(&one, day),
        "{label} next bill mismatch on {day}"
    );
    assert_eq!(
        ho.certificate.as_ref().map(|c| c.status.as_str()),
        Some("CERTIFIED"),
        "{label} hand-over cert failed on {day}: {:?}",
        ho.certificate.as_ref().map(|c| &c.invariants)
    );
}

#[test]
fn issue_378_five_reported_loans_and_cert() {
    let b = 88_849;
    let feb_to_apr = || {
        vec![
            dep("P1", "2026-02-01", b),
            dep("P2", "2026-03-01", b),
            dep("P3", "2026-04-01", b),
        ]
    };

    // Loan 1: DSI, May bill paid in full before SKIP -> SKIP_ALREADY_PAID, $6,827.49
    let l1 = base_loan(
        BillingModel::DailySimpleInterest,
        SkipInterestRule::Waived,
        vec![
            dep("P1", "2026-02-01", b),
            dep("P2", "2026-03-01", b),
            dep("P3", "2026-04-04", b),
            dep("P4", "2026-04-19", b),
        ],
    );
    let h1 = hand_over(&l1, &["2026-04-10"]);
    assert_parity(&l1, &h1, "2026-05-15", "loan1");
    let r1 = evaluate_servicing_loan(&up_to(&h1, "2026-05-15")).unwrap();
    assert_eq!(r1.summary.payoff_quote_cents, 682_749);
    assert!(r1.warnings.iter().any(|w| w.code == "SKIP_ALREADY_PAID"));

    // Loan 2: MOB BY_DAYS WAIVED, $500 ahead -> $7,132.13, $0 past due
    let mut deps2 = feb_to_apr();
    deps2.push(dep("P4", "2026-04-19", 50_000));
    let mut l2 = base_loan(BillingModel::MonthlyOnBalance, SkipInterestRule::Waived, deps2);
    l2.partial_months = PartialMonthRule::ByDays;
    let h2 = hand_over(&l2, &["2026-04-24"]);
    assert_parity(&l2, &h2, "2026-05-10", "loan2");
    let r2 = evaluate_servicing_loan(&up_to(&h2, "2026-05-10")).unwrap();
    assert_eq!(r2.summary.payoff_quote_cents, 713_213);
    assert_eq!(r2.summary.total_past_due_cents, 0);

    // Loan 3: MOB WAIVED, $500 ahead -> $7,110.80 on Apr 28, $7,132.13 on May 10
    let mut deps3 = feb_to_apr();
    deps3.push(dep("P4", "2026-04-19", 50_000));
    let l3 = base_loan(BillingModel::MonthlyOnBalance, SkipInterestRule::Waived, deps3);
    let h3 = hand_over(&l3, &["2026-04-24"]);
    assert_parity(&l3, &h3, "2026-04-28", "loan3-apr28");
    assert_parity(&l3, &h3, "2026-05-10", "loan3-may10");
    assert_eq!(
        evaluate_servicing_loan(&up_to(&h3, "2026-04-28")).unwrap().summary.payoff_quote_cents,
        711_080
    );

    // Loan 4: MOB WAIVED, $20 ahead -> $7,590.80 on Apr 28
    let mut deps4 = feb_to_apr();
    deps4.push(dep("P4", "2026-04-19", 2_000));
    let l4 = base_loan(BillingModel::MonthlyOnBalance, SkipInterestRule::Waived, deps4);
    let h4 = hand_over(&l4, &["2026-04-24"]);
    assert_parity(&l4, &h4, "2026-04-28", "loan4");
    assert_eq!(
        evaluate_servicing_loan(&up_to(&h4, "2026-04-28")).unwrap().summary.payoff_quote_cents,
        759_080
    );

    // Loan 5: MOB DUE_DATE NEXT_BILL, $500 ahead -> $7,208.47 on May 10
    let mut deps5 = feb_to_apr();
    deps5.push(dep("P4", "2026-04-19", 50_000));
    let mut l5 = base_loan(BillingModel::MonthlyOnBalance, SkipInterestRule::NextBill, deps5);
    l5.regular_payments_count_from = RegularPaymentCountRule::DueDate;
    let h5 = hand_over(&l5, &["2026-04-24"]);
    assert_parity(&l5, &h5, "2026-05-10", "loan5");
    assert_eq!(
        evaluate_servicing_loan(&up_to(&h5, "2026-05-10")).unwrap().summary.payoff_quote_cents,
        720_847
    );
}

#[test]
fn issue_378_all_skip_rules_and_double_handoff() {
    let b = 88_849;
    let rules = [
        SkipInterestRule::Waived,
        SkipInterestRule::AtEnd,
        SkipInterestRule::NextBill,
        SkipInterestRule::NextPayments,
    ];
    for rule in rules {
        for amount in [2_000, 50_000, b, 120_000] {
            let mut loan = base_loan(
                BillingModel::MonthlyOnBalance,
                rule,
                vec![
                    dep("P1", "2026-02-01", b),
                    dep("P2", "2026-03-01", b),
                    dep("P3", "2026-04-01", b),
                    dep("P4", "2026-04-19", amount),
                ],
            );
            loan.partial_months = PartialMonthRule::ByDays;
            let h1 = hand_over(&loan, &["2026-04-22"]);
            let h2 = hand_over(&loan, &["2026-04-12", "2026-04-20"]);
            assert_parity(&loan, &h1, "2026-05-10", &format!("{rule:?}-{amount}-h1"));
            assert_parity(&loan, &h2, "2026-05-10", &format!("{rule:?}-{amount}-h2"));
        }
    }
}

#[test]
fn issue_378_by_days_waived_rate_override_and_same_day_credit() {
    let b = 88_849;
    // 1. BY_DAYS + SKIP(WAIVED) + mid-month rateOverride after hand-over
    let mut loan = base_loan(
        BillingModel::MonthlyOnBalance,
        SkipInterestRule::Waived,
        vec![
            dep("P1", "2026-02-01", b),
            dep("P2", "2026-03-01", b),
            dep("P3", "2026-04-01", b),
            dep("P4", "2026-04-19", 50_000),
        ],
    );
    loan.partial_months = PartialMonthRule::ByDays;
    loan.rate_overrides = vec![ServicingRateOverride {
        effective_date: "2026-04-28".into(),
        annual_rate_bps: 1800,
        annual_rate_pct: None,
        entered_date: None,
        label: String::new(),
        ignore_floor: false,
        ignore_cap: false,
        planned_at_origination: false,
    }];
    let handed = hand_over(&loan, &["2026-04-24"]);
    assert_parity(&loan, &handed, "2026-05-10", "by-days-waived-rate-override");

    // 2. creditUnusedDaysOnPayoff: SAME_DAY + SKIP(WAIVED|AT_END) after hand-over
    for rule in [SkipInterestRule::Waived, SkipInterestRule::AtEnd] {
        let mut l = base_loan(
            BillingModel::MonthlyOnBalance,
            rule,
            vec![
                dep("P1", "2026-02-01", b),
                dep("P2", "2026-03-01", b),
                dep("P3", "2026-04-01", b),
                dep("P4", "2026-04-19", 50_000),
            ],
        );
        l.credit_unused_days_on_payoff = UnusedDaysCredit::SameDay;
        let h = hand_over(&l, &["2026-04-24"]);
        assert_parity(&l, &h, "2026-04-28", &format!("same-day-credit-{rule:?}-apr28"));
        assert_parity(&l, &h, "2026-05-10", &format!("same-day-credit-{rule:?}-may10"));
    }

    // 3. SKIP(AT_END) before hand-over + second hand-over (open_month_waits guard)
    let mut l_pre = base_loan(
        BillingModel::MonthlyOnBalance,
        SkipInterestRule::AtEnd,
        vec![
            dep("P1", "2026-02-01", b),
            dep("P2", "2026-03-01", b),
            dep("P3", "2026-04-01", b),
            dep("P4", "2026-04-19", 50_000),
        ],
    );
    l_pre.changes = vec![skip_change("S", "2026-04-20", "2026-05-01", SkipInterestRule::AtEnd)];
    let h_double = hand_over(&l_pre, &["2026-04-22", "2026-04-25"]);
    assert_parity(&l_pre, &h_double, "2026-05-10", "at-end-double-handoff");
}

#[test]
fn issue_378_unsorted_changes_and_adversarial_opening_bounds() {
    let b = 88_849;
    let mut loan = base_loan(
        BillingModel::MonthlyOnBalance,
        SkipInterestRule::Waived,
        vec![
            dep("P1", "2026-02-01", b),
            dep("P2", "2026-03-01", b),
            dep("P3", "2026-04-01", b),
            dep("P4", "2026-04-19", 50_000),
        ],
    );
    // Later NEXT_BILL listed before earlier WAIVED: chronological earliest skip must win.
    loan.changes = vec![
        skip_change("S-LATE", "2026-04-27", "2026-05-01", SkipInterestRule::NextBill),
        skip_change("S-EARLY", "2026-04-26", "2026-05-01", SkipInterestRule::Waived),
    ];
    let handed = hand_over(&loan, &["2026-04-24"]);
    assert_parity(&loan, &handed, "2026-05-10", "unsorted-skips");

    // Out-of-range opening interest fields must fail closed.
    let mut bad_paid = handed.clone();
    bad_paid.opening.as_mut().unwrap().current_period_paid_interest_cents = Some(-1);
    assert!(evaluate_servicing_loan(&bad_paid).is_err());

    let mut bad_unpaid = handed.clone();
    bad_unpaid.opening.as_mut().unwrap().current_period_unpaid_interest_cents = Some(-1);
    assert!(evaluate_servicing_loan(&bad_unpaid).is_err());

    let mut huge_paid = handed;
    huge_paid.opening.as_mut().unwrap().current_period_paid_interest_cents =
        Some(twinpencils_core::MAX_MONETARY_CENTS + 1);
    assert!(evaluate_servicing_loan(&huge_paid).is_err());
}
