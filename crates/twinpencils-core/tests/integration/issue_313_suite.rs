//! Regression, negative-control, and tamper-killer suite for Issue #313
//! ("Running list 14: what 0.24.0 left open", including Comment 3 / Question D).

use serde_json::json;
use twinpencils_core::calendar::DayCountConvention;
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{
    evaluate_servicing_loan, AllocationStrategy, BillingModel, DatedFeeKind,
    PartialMonthRule, RateChangePaymentRule, ServicingBalanceMod, ServicingChange,
    ServicingDatedFee, ServicingDeposit, ServicingDueDateOverride, ServicingInterestAdjustment,
    ServicingLateFeeRule, ServicingLoanInput, TermChangePaymentRule,
};

const DUE_12: [&str; 12] = [
    "2026-02-01",
    "2026-03-01",
    "2026-04-01",
    "2026-05-01",
    "2026-06-01",
    "2026-07-01",
    "2026-08-01",
    "2026-09-01",
    "2026-10-01",
    "2026-11-01",
    "2026-12-01",
    "2027-01-01",
];

const MODELS: [BillingModel; 3] = [
    BillingModel::DailySimpleInterest,
    BillingModel::MonthlyOnBalance,
    BillingModel::Amortized,
];

fn base_loan(model: BillingModel) -> ServicingLoanInput {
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
        ..Default::default()
    }
}

fn paid(n: usize, amount_cents: i64) -> Vec<ServicingDeposit> {
    DUE_12
        .iter()
        .take(n)
        .enumerate()
        .map(|(i, &d)| ServicingDeposit {
            id: format!("P{:02}", i + 1),
            effective_date: d.into(),
            amount_cents,
            ..Default::default()
        })
        .collect()
}

fn flat_fee() -> ServicingLateFeeRule {
    serde_json::from_value(json!({
        "graceDays": 10,
        "applyToLoan": true,
        "calculation": { "mode": "FLAT_CENTS", "flatCents": 2500 }
    }))
    .unwrap()
}

fn pct_fee() -> ServicingLateFeeRule {
    serde_json::from_value(json!({
        "graceDays": 10,
        "applyToLoan": true,
        "calculation": { "mode": "PERCENT_OF_UNPAID", "rateBps": 500 }
    }))
    .unwrap()
}

fn modify(
    eff: &str,
    first_due: &str,
    payments: u32,
    rate_pct: f64,
    unpaid_interest: &str,
) -> ServicingChange {
    serde_json::from_value(json!({
        "id": "M",
        "type": "MODIFY",
        "effectiveDate": eff,
        "firstDueDate": first_due,
        "payments": payments,
        "annualRatePct": rate_pct,
        "pastDueBills": "KEEP",
        "unpaidInterest": unpaid_interest
    }))
    .unwrap()
}

fn handed_over(loan: &ServicingLoanInput, day: &str) -> ServicingLoanInput {
    let mut snap = loan.clone();
    snap.snapshot_date = day.into();
    let opening = evaluate_servicing_loan(&snap).unwrap().closing_snapshot;
    let mut next = loan.clone();
    next.start_date = day.into();
    next.principal_cents = opening.principal_cents;
    next.term_months = opening.payments_left;
    next.contract_payment_cents = opening.regular_payment_cents;
    next.interest_only_periods = 0;
    next.deposits = loan
        .deposits
        .iter()
        .filter(|d| d.effective_date.as_str() > day)
        .cloned()
        .collect();
    next.changes = loan
        .changes
        .iter()
        .filter(|c| {
            let v = serde_json::to_value(c).unwrap();
            v["effectiveDate"].as_str().unwrap_or("") > day
        })
        .cloned()
        .collect();
    next.opening = Some(opening);
    next
}

fn assert_certified(loan: &ServicingLoanInput, snapshot: &str, label: &str) {
    let mut input = loan.clone();
    input.snapshot_date = snapshot.into();
    let _ = evaluate_servicing_loan(&input).unwrap();
    let cert = certify_servicing_loan(&input).unwrap();
    assert_eq!(cert.invariants.len(), 7, "{label}: invariant count must stay 7");
    assert_eq!(
        cert.status,
        "CERTIFIED",
        "{label}: {}",
        cert.invariants
            .iter()
            .filter(|i| !i.passed)
            .map(|i| format!("{}: {}", i.id, i.detail))
            .collect::<Vec<_>>()
            .join(" | ")
    );
}

#[test]
fn issue_313_points_1_to_4_and_15() {
    // Point 1: MODIFY with firstDueDate == effectiveDate on older unpaid bill's due date gets distinct auto late fees.
    for m in MODELS {
        let mut loan = base_loan(m);
        loan.deposits = paid(3, 88_849);
        loan.late_fee_rule = Some(flat_fee());
        loan.changes = vec![modify("2026-05-01", "2026-05-01", 12, 6.0, "KEEP")];
        loan.snapshot_date = "2026-05-20".into();
        let rep = evaluate_servicing_loan(&loan).unwrap();
        assert_eq!(
            (rep.summary.total_past_due_cents, rep.highlights.days_past_due),
            (147_070, 19),
            "Point 1 {m:?}"
        );
        let mut ids: Vec<&str> = rep.fee_ledger.iter().map(|f| f.id.as_str()).collect();
        let orig = ids.len();
        ids.sort();
        ids.dedup();
        assert_eq!(ids.len(), orig, "Point 1 fee IDs must be unique on {m:?}");
    }

    // Point 2: MODIFY on due date of an open bill with unpaidInterest=FORGIVE certifies cleanly.
    for m in [BillingModel::DailySimpleInterest, BillingModel::MonthlyOnBalance] {
        let mut loan = base_loan(m);
        loan.deposits = paid(3, 88_849);
        loan.changes = vec![modify("2026-05-01", "2026-06-01", 8, 6.0, "FORGIVE")];
        loan.snapshot_date = "2026-05-01".into();
        assert_eq!(evaluate_servicing_loan(&loan).unwrap().summary.payoff_quote_cents, 761_080);
        assert_certified(&loan, "2026-05-01", &format!("Point 2 {m:?}"));
    }

    // Point 3: lateFeeRule + MODIFY viewed on the agreement day certifies cleanly.
    for m in MODELS {
        let mut loan = base_loan(m);
        loan.deposits = paid(2, 88_849);
        loan.late_fee_rule = Some(flat_fee());
        loan.changes = vec![modify("2026-06-15", "2026-07-01", 12, 12.0, "KEEP")];
        assert_certified(&loan, "2026-06-15", &format!("Point 3 {m:?}"));
    }

    // Point 4: AMORTIZED MODIFY after paid late fee does not double-count paid fee on last bill split.
    let mut p4 = base_loan(BillingModel::Amortized);
    p4.principal_cents = 100_000;
    p4.deposits = paid(9, 8_885);
    p4.fees = vec![
        ServicingDatedFee {
            id: "F1".into(),
            effective_date: "2026-03-12".into(),
            amount_cents: 1_500,
            kind: DatedFeeKind::Late,
            ..Default::default()
        },
        ServicingDatedFee {
            id: "F2".into(),
            effective_date: "2026-10-12".into(),
            amount_cents: 10_000,
            kind: DatedFeeKind::Late,
            ..Default::default()
        },
    ];
    p4.changes = vec![modify("2026-10-15", "2026-11-15", 3, 12.0, "KEEP")];
    p4.snapshot_date = "2026-10-20".into();
    let r4 = evaluate_servicing_loan(&p4).unwrap();
    let last = r4.bills.last().unwrap();
    assert_eq!((last.scheduled_principal_cents, last.scheduled_interest_cents), (19_342, 93));
    assert_certified(&p4, "2026-10-20", "Point 4");

    // Point 15: MODIFY with firstDueDate strictly before effectiveDate is refused.
    for m in MODELS {
        let mut p15 = base_loan(m);
        p15.deposits = paid(3, 88_849);
        p15.changes = vec![modify("2026-05-01", "2026-04-15", 9, 6.0, "KEEP")];
        p15.snapshot_date = "2026-05-01".into();
        let err = evaluate_servicing_loan(&p15).unwrap_err();
        assert!(err.contains("before effectiveDate"), "Point 15 {m:?}: {err}");
    }
}

#[test]
fn issue_313_points_5_to_14() {
    // Point 5: MOB early payment + handoff + future DUE_DATE move match on every day.
    let mut p5 = base_loan(BillingModel::MonthlyOnBalance);
    p5.contract_payment_cents = Some(88_849);
    p5.deposits = paid(5, 88_849);
    p5.deposits.push(ServicingDeposit {
        id: "E".into(),
        effective_date: "2026-06-21".into(),
        amount_cents: 44_425,
        ..Default::default()
    });
    p5.changes = vec![serde_json::from_value(json!({
        "id": "C", "type": "DUE_DATE", "effectiveDate": "2026-06-25",
        "dueDate": "2026-07-01", "newDueDate": "2026-07-10"
    }))
    .unwrap()];
    let p5_next = handed_over(&p5, "2026-06-22");
    for d in ["2026-06-25", "2026-07-01", "2026-07-10", "2026-07-15", "2026-08-01", "2026-08-10"] {
        let mut a = p5.clone();
        a.snapshot_date = d.into();
        let mut b = p5_next.clone();
        b.snapshot_date = d.into();
        assert_eq!(
            evaluate_servicing_loan(&b).unwrap().summary.payoff_quote_cents,
            evaluate_servicing_loan(&a).unwrap().summary.payoff_quote_cents,
            "Point 5 {d}"
        );
        assert_certified(&a, d, &format!("Point 5 one-run {d}"));
        assert_certified(&b, d, &format!("Point 5 handoff {d}"));
    }

    // Point 6: AMORTIZED IO paid down to $0.04 hands over cleanly without IO > paymentsLeft error.
    let mut p6 = base_loan(BillingModel::Amortized);
    p6.principal_cents = 202_700;
    p6.annual_rate_bps = 2999;
    p6.annual_rate_pct = Some(29.99);
    p6.start_date = "2026-05-29".into();
    p6.convention = DayCountConvention::ActualActual;
    p6.interest_only_periods = 7;
    p6.deposits = vec![
        ServicingDeposit { id: "A".into(), effective_date: "2026-06-29".into(), amount_cents: 5_163, ..Default::default() },
        ServicingDeposit { id: "B".into(), effective_date: "2026-07-13".into(), amount_cents: 202_752, ..Default::default() },
        ServicingDeposit { id: "C".into(), effective_date: "2026-07-15".into(), amount_cents: 89_900, apply_to: vec!["PRINCIPAL".into()], ..Default::default() },
    ];
    let mut p6_next = handed_over(&p6, "2026-08-11");
    p6.snapshot_date = "2026-08-12".into();
    p6_next.snapshot_date = "2026-08-12".into();
    assert_eq!(
        evaluate_servicing_loan(&p6_next).unwrap().summary.payoff_quote_cents,
        evaluate_servicing_loan(&p6).unwrap().summary.payoff_quote_cents
    );

    // Point 7: AMORTIZED DUE_DATE after handoff targeting a prepaidFuturePeriods bill.
    let mut p7 = base_loan(BillingModel::Amortized);
    p7.deposits = paid(5, 88_849);
    p7.deposits.push(ServicingDeposit {
        id: "E".into(),
        effective_date: "2026-06-21".into(),
        amount_cents: 200_000,
        ..Default::default()
    });
    p7.changes = vec![serde_json::from_value(json!({
        "id": "D", "type": "DUE_DATE", "effectiveDate": "2026-06-25",
        "dueDate": "2026-08-01", "newDueDate": "2026-08-10"
    }))
    .unwrap()];
    let mut p7_next = handed_over(&p7, "2026-06-22");
    p7.snapshot_date = "2026-08-15".into();
    p7_next.snapshot_date = "2026-08-15".into();
    assert_eq!(
        evaluate_servicing_loan(&p7_next).unwrap().summary.payoff_quote_cents,
        evaluate_servicing_loan(&p7).unwrap().summary.payoff_quote_cents
    );

    // Point 8: AMORTIZED with delinquencyThresholdCents=100 clears DPD when trimmed to $0.03.
    let mut p8 = base_loan(BillingModel::Amortized);
    p8.principal_cents = 80_000;
    p8.annual_rate_bps = 600;
    p8.annual_rate_pct = Some(6.0);
    p8.term_months = 18;
    p8.start_date = "2025-02-03".into();
    p8.contract_payment_cents = Some(4_890);
    p8.delinquency_threshold_cents = 100;
    p8.deposits = vec![ServicingDeposit { id: "P".into(), effective_date: "2025-12-03".into(), amount_cents: 50_000, ..Default::default() }];
    p8.interest_adjustments = vec![ServicingInterestAdjustment { id: "C".into(), effective_date: "2025-11-09".into(), amount_cents: -600, ..Default::default() }];
    p8.snapshot_date = "2026-08-04".into();
    let r8 = evaluate_servicing_loan(&p8).unwrap();
    for b in r8.bills.iter().filter(|b| b.remaining_due_cents > 0 && b.remaining_due_cents <= 100) {
        assert_eq!(b.days_past_due, 0, "Point 8 bill {}", b.bill_no);
        assert_ne!(b.status, "PAST_DUE", "Point 8 bill {}", b.bill_no);
    }
    assert_certified(&p8, "2026-08-04", "Point 8");

    // Point 9: MOB RE_AGE(moveMissedToEnd=false) certifies just like true.
    let p9 = |move_to_end: bool| {
        let mut l = base_loan(BillingModel::MonthlyOnBalance);
        l.changes = vec![serde_json::from_value(json!({
            "id": "R", "type": "RE_AGE", "effectiveDate": "2026-02-20", "moveMissedToEnd": move_to_end
        }))
        .unwrap()];
        l.deposits = vec![ServicingDeposit { id: "P".into(), effective_date: "2026-02-27".into(), amount_cents: 88_849, ..Default::default() }];
        l.snapshot_date = "2026-02-27".into();
        l
    };
    assert_eq!(
        evaluate_servicing_loan(&p9(false)).unwrap().summary.payoff_quote_cents,
        evaluate_servicing_loan(&p9(true)).unwrap().summary.payoff_quote_cents
    );
    assert_certified(&p9(false), "2026-02-27", "Point 9");

    // Point 10: AMORTIZED MODIFY after fee-displaced principal closes when listed bills are paid.
    let mut p10 = base_loan(BillingModel::Amortized);
    p10.principal_cents = 600_000;
    p10.annual_rate_bps = 1800;
    p10.annual_rate_pct = Some(18.0);
    p10.term_months = 3;
    p10.start_date = "2026-01-15".into();
    p10.convention = DayCountConvention::ActualActualIcma;
    p10.deposits = vec![ServicingDeposit { id: "P".into(), effective_date: "2026-03-09".into(), amount_cents: 206_030, ..Default::default() }];
    p10.fees = vec![
        ServicingDatedFee { id: "F1".into(), effective_date: "2026-03-18".into(), amount_cents: 1_500, kind: DatedFeeKind::Late, ..Default::default() },
        ServicingDatedFee { id: "F2".into(), effective_date: "2026-03-20".into(), amount_cents: 1_500, kind: DatedFeeKind::Late, ..Default::default() },
    ];
    p10.changes = vec![modify("2026-04-23", "2026-05-23", 4, 6.0, "KEEP")];
    p10.snapshot_date = "2026-04-23".into();
    let r10 = evaluate_servicing_loan(&p10).unwrap();
    for (i, b) in r10.bills.iter().filter(|b| b.remaining_due_cents > 0).enumerate() {
        p10.deposits.push(ServicingDeposit {
            id: format!("Q{i}"),
            effective_date: if b.due_date.as_str() > "2026-04-23" { b.due_date.clone() } else { "2026-04-23".into() },
            amount_cents: b.remaining_due_cents,
            ..Default::default()
        });
    }
    p10.snapshot_date = "2026-09-01".into();
    assert_eq!(evaluate_servicing_loan(&p10).unwrap().summary.payoff_quote_cents, 0);

    // Point 11: AMORTIZED write-down ending loan after late fee certifies cleanly.
    let mut p11 = base_loan(BillingModel::Amortized);
    p11.principal_cents = 120_000;
    p11.annual_rate_bps = 2999;
    p11.annual_rate_pct = Some(29.99);
    p11.term_months = 6;
    p11.start_date = "2026-05-01".into();
    p11.convention = DayCountConvention::Actual365;
    p11.fees = vec![ServicingDatedFee { id: "F".into(), effective_date: "2026-07-06".into(), amount_cents: 2_500, kind: DatedFeeKind::Late, ..Default::default() }];
    p11.deposits = [
        ("2026-06-01", 21_800),
        ("2026-07-25", 22_800),
        ("2026-08-01", 21_800),
        ("2026-09-01", 21_800),
        ("2026-10-01", 21_800),
        ("2026-10-06", 21_800),
    ]
    .iter()
    .enumerate()
    .map(|(i, &(d, amt))| ServicingDeposit { id: format!("P{i}"), effective_date: d.into(), amount_cents: amt, ..Default::default() })
    .collect();
    p11.balance_modifications = vec![ServicingBalanceMod { id: "W".into(), effective_date: "2026-11-20".into(), amount_cents: -1_503, ..Default::default() }];
    p11.snapshot_date = "2026-11-20".into();
    assert_eq!(evaluate_servicing_loan(&p11).unwrap().summary.payoff_quote_cents, 0);
    assert_certified(&p11, "2026-11-20", "Point 11");

    // Point 12: AMORTIZED unpaid late fees + TERM/RATE on June 15 keep same-day payoff at $8,746.28.
    let mut p12 = base_loan(BillingModel::Amortized);
    p12.deposits = paid(2, 88_849);
    p12.late_fee_rule = Some(flat_fee());
    p12.snapshot_date = "2026-06-15".into();
    assert_eq!(evaluate_servicing_loan(&p12).unwrap().summary.payoff_quote_cents, 874_628);
    for ch in [
        ServicingChange::Term { id: "C".into(), effective_date: "2026-06-15".into(), entered_date: None, add_payments: 4, payment: TermChangePaymentRule::Recalculate, first_due_date: None },
        ServicingChange::Term { id: "C".into(), effective_date: "2026-06-15".into(), entered_date: None, add_payments: 4, payment: TermChangePaymentRule::Keep, first_due_date: None },
        ServicingChange::Rate { id: "C".into(), effective_date: "2026-06-15".into(), entered_date: None, annual_rate_bps: 600, annual_rate_pct: Some(6.0), payment: RateChangePaymentRule::Recalculate, ignore_floor: false, ignore_cap: false, first_due_date: None, until: None },
    ] {
        let mut with_ch = p12.clone();
        with_ch.changes = vec![ch];
        assert_eq!(evaluate_servicing_loan(&with_ch).unwrap().summary.payoff_quote_cents, 874_628);
    }

    // Point 13: Paid-off DSI handed over Dec 20 + TERM +3 on Jan 1 matches one run.
    let mut p13_base = base_loan(BillingModel::DailySimpleInterest);
    p13_base.deposits = paid(5, 88_849);
    p13_base.snapshot_date = "2026-06-15".into();
    let po13 = evaluate_servicing_loan(&p13_base).unwrap().summary.payoff_quote_cents;
    let mut p13 = p13_base.clone();
    p13.deposits.push(ServicingDeposit { id: "Z".into(), effective_date: "2026-06-15".into(), amount_cents: po13, ..Default::default() });
    p13.changes = vec![ServicingChange::Term { id: "T".into(), effective_date: "2027-01-01".into(), entered_date: None, add_payments: 3, payment: TermChangePaymentRule::Keep, first_due_date: None }];
    let mut p13_next = handed_over(&p13, "2026-12-20");
    p13.snapshot_date = "2027-01-05".into();
    p13_next.snapshot_date = "2027-01-05".into();
    assert_eq!(
        evaluate_servicing_loan(&p13_next).unwrap().summary.payoff_quote_cents,
        evaluate_servicing_loan(&p13).unwrap().summary.payoff_quote_cents
    );

    // Point 14: DSI KEEP_FRACTION near the end: open bills sum equals payoffQuoteCents.
    let mut p14: ServicingLoanInput = serde_json::from_value(json!({
        "id": "L", "name": "L", "startDate": "2025-11-21", "principalCents": 2315109,
        "annualRatePct": 3, "termMonths": 18, "billingModel": "DAILY_SIMPLE_INTEREST",
        "convention": "ACTUAL_365", "allocationStrategy": "FIFO", "roundingMode": "ROUND_HALF_UP",
        "interestRoundingRule": "KEEP_FRACTION", "contractPaymentCents": 197531,
        "snapshotDate": "2025-11-21", "deposits": []
    }))
    .unwrap();
    let due_dates: Vec<String> = evaluate_servicing_loan(&p14)
        .unwrap()
        .bills
        .into_iter()
        .map(|b| b.due_date)
        .filter(|d| d.as_str() < "2026-11-21")
        .collect();
    p14.deposits = due_dates
        .into_iter()
        .enumerate()
        .map(|(i, d)| ServicingDeposit { id: format!("P{i}"), effective_date: d, amount_cents: 197_531, ..Default::default() })
        .collect();
    p14.deposits.push(ServicingDeposit { id: "X".into(), effective_date: "2026-03-11".into(), amount_cents: 6_800, ..Default::default() });
    p14.snapshot_date = "2026-12-06".into();
    let r14 = evaluate_servicing_loan(&p14).unwrap();
    let open_sum: i64 = r14.bills.iter().filter(|b| b.remaining_due_cents > 0).map(|b| b.remaining_due_cents).sum();
    assert_eq!(open_sum, r14.summary.payoff_quote_cents);
}

#[test]
fn issue_313_question_c_mob_whole_vs_by_days_and_cert() {
    let make = |mode: PartialMonthRule| {
        let mut l = base_loan(BillingModel::MonthlyOnBalance);
        l.annual_rate_bps = 1800;
        l.annual_rate_pct = Some(18.0);
        l.partial_months = mode;
        l.due_date_overrides = vec![
            ServicingDueDateOverride { period: 6, due_date: "2026-08-01".into(), reason: String::new() },
            ServicingDueDateOverride { period: 7, due_date: "2026-09-01".into(), reason: String::new() },
            ServicingDueDateOverride { period: 8, due_date: "2026-11-01".into(), reason: String::new() },
            ServicingDueDateOverride { period: 9, due_date: "2026-12-01".into(), reason: String::new() },
            ServicingDueDateOverride { period: 10, due_date: "2027-01-01".into(), reason: String::new() },
            ServicingDueDateOverride { period: 11, due_date: "2027-02-01".into(), reason: String::new() },
            ServicingDueDateOverride { period: 12, due_date: "2027-03-01".into(), reason: String::new() },
        ];
        l.deposits = paid(4, 91_680);
        l.deposits.push(ServicingDeposit {
            id: "P5".into(),
            effective_date: "2026-06-01".into(),
            amount_cents: 6 * 91_680,
            ..Default::default()
        });
        l.snapshot_date = "2027-04-15".into();
        l
    };

    let whole = make(PartialMonthRule::Whole);
    let r_whole = evaluate_servicing_loan(&whole).unwrap();
    assert_certified(&whole, "2027-04-15", "Question C WHOLE");

    let by_days = make(PartialMonthRule::ByDays);
    let r_by_days = evaluate_servicing_loan(&by_days).unwrap();
    assert_certified(&by_days, "2027-04-15", "Question C BY_DAYS");
    assert!(
        r_by_days.summary.payoff_quote_cents > r_whole.summary.payoff_quote_cents,
        "BY_DAYS ({}) must charge more than WHOLE ({}) across 2-month gaps",
        r_by_days.summary.payoff_quote_cents,
        r_whole.summary.payoff_quote_cents
    );
}

#[test]
fn issue_313_question_d_same_day_catchup_and_adr0011_lump_sum() {
    let rate = ServicingChange::Rate {
        id: "C".into(),
        effective_date: "2026-10-15".into(),
        entered_date: None,
        annual_rate_bps: 1800,
        annual_rate_pct: Some(18.0),
        payment: RateChangePaymentRule::Recalculate,
        ignore_floor: false,
        ignore_cap: false,
        first_due_date: None,
        until: None,
    };
    let term = ServicingChange::Term {
        id: "C".into(),
        effective_date: "2026-10-15".into(),
        entered_date: None,
        add_payments: 3,
        payment: TermChangePaymentRule::Recalculate,
        first_due_date: None,
    };

    for m in MODELS {
        for ch in [rate.clone(), term.clone()] {
            for fee in [None, Some(flat_fee()), Some(pct_fee())] {
                let mut loan = base_loan(m);
                loan.deposits = paid(7, 88_849);
                loan.changes = vec![ch.clone()];
                loan.late_fee_rule = fee;
                loan.snapshot_date = "2026-10-15".into();
                let r = evaluate_servicing_loan(&loan).unwrap();
                assert_certified(&loan, "2026-10-15", &format!("Q D cert {m:?}"));
                let mut by_day: std::collections::BTreeMap<String, i64> = std::collections::BTreeMap::new();
                let mut last_due = String::new();
                for b in r.bills.iter().filter(|b| b.remaining_due_cents > 0) {
                    let d = if b.due_date.as_str() < "2026-10-15" { "2026-10-15" } else { b.due_date.as_str() };
                    *by_day.entry(d.into()).or_insert(0) += b.remaining_due_cents;
                    last_due = b.due_date.clone();
                }
                let mut after = loan.clone();
                for (i, (d, amt)) in by_day.into_iter().enumerate() {
                    after.deposits.push(ServicingDeposit { id: format!("Q{i}"), effective_date: d, amount_cents: amt, ..Default::default() });
                }
                after.snapshot_date = "2026-11-02".into();
                assert_eq!(evaluate_servicing_loan(&after).unwrap().summary.total_past_due_cents, 0, "Q D Nov 2 {m:?}");
                after.snapshot_date = format!("{}", twinpencils_core::date::Ymd::parse(&last_due).unwrap().add_days(1));
                assert_eq!(evaluate_servicing_loan(&after).unwrap().summary.payoff_quote_cents, 0, "Q D end {m:?}");
            }
        }
    }

    // ADR 0011 negative control: a same-day lump sum on a current loan STILL lowers the recalculated payment.
    for m in MODELS {
        let mut no_lump = base_loan(m);
        no_lump.deposits = paid(7, 88_849);
        no_lump.changes = vec![rate.clone()];
        no_lump.snapshot_date = "2026-08-15".into();
        let mut with_lump = no_lump.clone();
        with_lump.changes = vec![ServicingChange::Rate {
            id: "C".into(),
            effective_date: "2026-08-15".into(),
            entered_date: None,
            annual_rate_bps: 1800,
            annual_rate_pct: Some(18.0),
            payment: RateChangePaymentRule::Recalculate,
            ignore_floor: false,
            ignore_cap: false,
            first_due_date: None,
            until: None,
        }];
        no_lump.changes = with_lump.changes.clone();
        with_lump.deposits.push(ServicingDeposit {
            id: "LUMP".into(),
            effective_date: "2026-08-15".into(),
            amount_cents: 200_000,
            apply_to: vec!["PRINCIPAL".into()],
            ..Default::default()
        });
        let p_no = evaluate_servicing_loan(&no_lump).unwrap().bills[7].total_due_cents;
        let p_yes = evaluate_servicing_loan(&with_lump).unwrap().bills[7].total_due_cents;
        assert!(p_yes < p_no, "ADR 0011 {m:?}: lump sum payment ({p_yes}) must be < no-lump ({p_no})");
    }
}

#[test]
fn issue_313_tamper_killer_prin_sum_without_fee_credit() {
    // Tamper killer for Point 11: when paid off (open_bills_replay_ran == false) and
    // late_fee_credit_cents == 0, inflating scheduled_principal_cents under extra/forgive
    // must still fail certification.
    let mut loan = base_loan(BillingModel::Amortized);
    loan.deposits = vec![ServicingDeposit {
        id: "E".into(),
        effective_date: "2026-02-01".into(),
        amount_cents: 1_010_000,
        ..Default::default()
    }];
    loan.snapshot_date = "2026-02-01".into();
    let mut rep = evaluate_servicing_loan(&loan).unwrap();
    assert!(rep.highlights.is_paid_in_full);
    assert_eq!(verify_servicing_report_invariants(&loan, &rep).unwrap().status, "CERTIFIED");
    assert_eq!(rep.bills.iter().map(|b| b.late_fee_credit_cents).sum::<i64>(), 0);
    rep.bills[0].scheduled_principal_cents += 500;
    let tampered = verify_servicing_report_invariants(&loan, &rep).unwrap();
    assert_ne!(tampered.status, "CERTIFIED", "Unbacked principal inflation must fail certification");
}
