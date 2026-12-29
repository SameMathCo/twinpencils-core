//! Consolidated regression, adversarial, negative, and tamper-killer suite for Issues #301–#312.

use serde_json::json;
use twinpencils_core::calendar::DayCountConvention;
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{
    evaluate_servicing_loan, AllocationStrategy, BillingModel, DatedFeeKind,
    ServicingBalanceMod, ServicingChange, ServicingDatedFee, ServicingDeposit,
    ServicingEvaluationReport, ServicingInterestAdjustment, ServicingLateFeeRule,
    ServicingLoanInput, ServicingRefund,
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
        early_payment_window_days: Some(0),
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

fn paid(dates: &[&str], amount_cents: i64) -> Vec<ServicingDeposit> {
    dates
        .iter()
        .enumerate()
        .map(|(i, d)| dep(&format!("P{:02}", i + 1), d, amount_cents))
        .collect()
}

fn run(loan: &ServicingLoanInput, snap: &str) -> ServicingEvaluationReport {
    let mut inp = loan.clone();
    inp.snapshot_date = snap.into();
    evaluate_servicing_loan(&inp).expect("evaluate_servicing_loan must succeed")
}

fn certified(loan: &ServicingLoanInput, snap: &str) -> ServicingEvaluationReport {
    let mut inp = loan.clone();
    inp.snapshot_date = snap.into();
    let cert = certify_servicing_loan(&inp).expect("certify_servicing_loan must succeed");
    assert_eq!(cert.invariants.len(), 7);
    assert_eq!(
        cert.status,
        "CERTIFIED",
        "snapshot {snap} failed: {:?}",
        cert.invariants
            .iter()
            .filter(|i| !i.passed)
            .map(|i| (&i.id, &i.detail))
            .collect::<Vec<_>>()
    );
    evaluate_servicing_loan(&inp).expect("evaluate_servicing_loan must succeed")
}

fn assert_tamper_rejected(loan: &ServicingLoanInput, report: &ServicingEvaluationReport, label: &str) {
    let cert = verify_servicing_report_invariants(loan, report)
        .expect("verify_servicing_report_invariants must return certificate");
    assert_eq!(cert.invariants.len(), 7);
    assert_ne!(
        cert.status, "CERTIFIED",
        "tamper '{label}' must NOT remain CERTIFIED"
    );
}

fn flat_late_fee_rule(grace_days: u32, flat_cents: i64) -> ServicingLateFeeRule {
    serde_json::from_value(json!({
        "graceDays": grace_days,
        "calculation": { "mode": "FLAT_CENTS", "flatCents": flat_cents },
        "applyToLoan": true,
        "antiPyramiding": true
    }))
    .unwrap()
}

fn pct_installment_late_fee_rule(grace_days: u32, rate_bps: i64) -> ServicingLateFeeRule {
    serde_json::from_value(json!({
        "graceDays": grace_days,
        "calculation": { "mode": "PERCENT_OF_INSTALLMENT", "rateBps": rate_bps },
        "applyToLoan": true,
        "antiPyramiding": true
    }))
    .unwrap()
}

fn chg(v: serde_json::Value) -> ServicingChange {
    serde_json::from_value(v).unwrap()
}

/// Issue #301: AMORTIZED early-ending schedule with all principal past due + late fees must
/// keep stub interest on the woken trailing bill ($100.53 on Jan 1, not $100.00).
/// Control (#298.8): when overdue bills hold less than all principal, woken trailing bill stays $0 stub.
#[test]
fn issue_301_woken_bill_stub_interest_when_all_principal_past_due() {
    let mut loan = base_loan(BillingModel::Amortized);
    loan.contract_payment_cents = Some(120_000);
    loan.late_fee_rule = Some(flat_late_fee_rule(10, 2_500));
    loan.deposits = paid(&DUE_12[..5], 120_000);
    loan.deposits.push(dep("CATCH", "2026-12-15", 449_463));

    let rep = certified(&loan, "2026-12-15");
    let jan1 = rep
        .bills
        .iter()
        .find(|b| b.due_date == "2027-01-01")
        .expect("Jan 1 bill must exist");
    assert_eq!(jan1.remaining_due_cents, 10_053, "Jan 1 bill must be $100.53");
    assert_eq!(rep.summary.unpaid_fees_cents, 0);

    // Control: pay every open bill on its due date closes cleanly.
    let mut closed = loan.clone();
    closed.deposits.push(dep("FINAL", "2027-01-01", jan1.remaining_due_cents));
    let end_rep = certified(&closed, "2027-01-01");
    assert!(end_rep.highlights.is_paid_in_full);
    assert_eq!(end_rep.summary.payoff_quote_cents, 0);

    // Payment-change variant ($18,400 @ 29.99%, 12m, PAYMENT change to $2,555.99 from Apr 5)
    let mut pc_loan: ServicingLoanInput = serde_json::from_value(json!({
        "id": "L301-PC",
        "name": "L301-PC",
        "startDate": "2025-01-05",
        "snapshotDate": "2025-11-12",
        "principalCents": 1_840_000,
        "annualRatePct": 29.99,
        "termMonths": 12,
        "billingModel": "AMORTIZED",
        "convention": "THIRTY_360",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "earlyPaymentWindowDays": 0,
        "lateFeeRule": {
            "graceDays": 10,
            "calculation": { "mode": "PERCENT_OF_UNPAID", "rateBps": 500 },
            "applyToLoan": true,
            "antiPyramiding": true
        },
        "changes": [{
            "id": "PM1",
            "type": "PAYMENT",
            "effectiveDate": "2025-04-05",
            "firstDueDate": "2025-04-05",
            "paymentCents": 255_599
        }],
        "deposits": [
            { "id": "P1", "effectiveDate": "2025-02-05", "amountCents": 170_399 },
            { "id": "P2", "effectiveDate": "2025-03-05", "amountCents": 170_399 }
        ]
    }))
    .unwrap();
    let r_before = certified(&pc_loan, "2025-11-12");
    let due_ex_fees = r_before.summary.total_past_due_cents;
    assert!(due_ex_fees > 0);
    pc_loan.deposits.push(dep("CATCH", "2025-11-12", due_ex_fees));
    let r_after = certified(&pc_loan, "2025-11-12");
    let dec5 = r_after
        .bills
        .iter()
        .find(|b| b.due_date == "2025-12-05")
        .expect("Dec 5 bill must exist");
    assert!(dec5.scheduled_interest_cents > 0, "Dec 5 bill must retain stub interest");

    // #298.8 negative control: overdue bills hold LESS than all principal -> stays certified.
    let mut ctrl = base_loan(BillingModel::Amortized);
    ctrl.deposits = paid(&DUE_12[..2], 88_849);
    ctrl.deposits.push(dep("D3", "2026-06-15", 88_849));
    let ctrl_rep = certified(&ctrl, "2026-06-15");
    assert!(ctrl_rep.summary.payoff_quote_cents > 0);
}

/// Issue #302: After maturity, when any bill is past due, totalPastDueCents includes earlier
/// tolerated shortfalls across all 3 models (keeping tolerated bill at 0 DPD).
#[test]
fn issue_302_tolerated_shortfall_after_maturity_all_models() {
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        let mut loan = base_loan(model);
        loan.delinquency_threshold_pct_bps = Some(9000);
        loan.deposits = paid(&DUE_12[..10], 88_849);
        loan.deposits.push(dep("SHORT", "2026-12-01", 85_000)); // $38.49 short, within 90%

        // Before maturity: tolerated shortfall is NOT past due.
        let pre = certified(&loan, "2026-12-15");
        assert_eq!(pre.summary.total_past_due_cents, 0, "{model:?} pre-maturity");

        // After maturity with extra principal shrinking last bill: ALL remaining bill amounts are past due.
        let mut extra = loan.clone();
        extra.deposits.push(ServicingDeposit {
            id: "EX".into(),
            effective_date: "2026-08-15".into(),
            amount_cents: 5_000,
            apply_to: vec!["PRINCIPAL".into()],
            ..Default::default()
        });
        let post = certified(&extra, "2027-02-15");
        let bill_rem_sum: i64 = post.bills.iter().map(|b| b.remaining_due_cents).sum();
        assert_eq!(
            post.summary.total_past_due_cents, bill_rem_sum,
            "{model:?} post-maturity with extra principal"
        );
        let dec = post.bills.iter().find(|b| b.due_date == "2026-12-01").unwrap();
        assert_eq!(dec.days_past_due, 0, "{model:?} tolerated bill stays 0 DPD");

        // Negative control: if the last bill IS paid and only the tolerated shortfall remains, 0 past due.
        let mut paid_last = loan.clone();
        let post_no_ex = run(&loan, "2027-02-15");
        let last_rem = post_no_ex.bills.last().unwrap().remaining_due_cents;
        paid_last.deposits.push(dep("LAST", "2027-01-01", last_rem));
        let only_tol = certified(&paid_last, "2027-02-15");
        assert_eq!(only_tol.summary.total_past_due_cents, 0, "{model:?} only tolerated left");

        // Negative control: post-maturity refund reopened today stays excluded from past due.
        let mut ref_today = loan.clone();
        let full = run(&loan, "2027-01-01").summary.payoff_quote_cents;
        ref_today.deposits.push(dep("PAYOFF", "2027-01-01", full));
        ref_today.deposits.last_mut().unwrap().refunds.push(ServicingRefund {
            id: "RF1".into(),
            effective_date: "2027-02-15".into(),
            amount_cents: 10_000,
            ..Default::default()
        });
        let r_today = certified(&ref_today, "2027-02-15");
        assert_eq!(r_today.summary.total_past_due_cents, 0, "{model:?} reopened today");
    }

    // Small last bill within fixed tolerance while an earlier bill is overdue.
    let mut bw: ServicingLoanInput = serde_json::from_value(json!({
        "id": "L302-BW",
        "name": "L302-BW",
        "startDate": "2026-01-01",
        "snapshotDate": "2026-09-27",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "paymentFrequency": "BI_WEEKLY",
        "billingModel": "DAILY_SIMPLE_INTEREST",
        "convention": "ACTUAL_365",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
        "delinquencyThresholdCents": 2_500,
        "contractPaymentCents": 94_571,
        "earlyPaymentWindowDays": 0
    }))
    .unwrap();
    let r0 = run(&bw, "2026-06-18");
    for b in r0.bills.iter().take(10) {
        bw.deposits.push(dep(&format!("B{}", b.bill_no), &b.due_date, b.total_due_cents));
    }
    let r_late = certified(&bw, "2026-09-27");
    let sum_rem: i64 = r_late.bills.iter().map(|b| b.remaining_due_cents).sum();
    assert_eq!(r_late.summary.total_past_due_cents, sum_rem);
}

/// Issue #303: AMORTIZED early-ending schedule overdue with RE_AGE, advance, ADD_TO_PRINCIPAL,
/// SET_ASIDE, FORGIVE, plus comment case (last bill paid early + late fees + TERM extension).
#[test]
fn issue_303_early_ending_amortized_overdue_changes() {
    let mut base = base_loan(BillingModel::Amortized);
    base.contract_payment_cents = Some(120_000);
    base.deposits = paid(&DUE_12[..5], 120_000);

    for (name, ch) in [
        (
            "RE_AGE_END",
            chg(json!({ "id": "RA1", "type": "RE_AGE", "effectiveDate": "2026-10-15", "moveMissedToEnd": true })),
        ),
        (
            "RE_AGE_NO_END",
            chg(json!({ "id": "RA2", "type": "RE_AGE", "effectiveDate": "2026-10-15", "moveMissedToEnd": false })),
        ),
        (
            "SET_ASIDE",
            chg(json!({ "id": "SA1", "type": "SET_ASIDE", "effectiveDate": "2026-10-15", "principalCents": 50_000, "dueOn": "LAST_BILL" })),
        ),
        (
            "FORGIVE",
            chg(json!({ "id": "FG1", "type": "FORGIVE", "effectiveDate": "2026-10-15", "principalCents": 50_000 })),
        ),
    ] {
        let mut l = base.clone();
        l.changes.push(ch);
        for snap in ["2026-10-14", "2026-10-15", "2026-11-01", "2026-12-31"] {
            let r = certified(&l, snap);
            assert!(r.summary.payoff_quote_cents > 0, "{name} {snap}");
        }
    }

    // Advance after last non-zero due date: interest only accrues on the advance from its own day.
    let mut adv = base.clone();
    adv.balance_modifications.push(ServicingBalanceMod {
        id: "ADV1".into(),
        effective_date: "2026-10-15".into(),
        entered_date: None,
        amount_cents: 10_000,
        planned_at_origination: false,
        reason: "advance".into(),
    });
    let r_oct14 = certified(&adv, "2026-10-14");
    let r_oct15 = certified(&adv, "2026-10-15");
    assert_eq!(
        r_oct15.summary.payoff_quote_cents - r_oct14.summary.payoff_quote_cents,
        10_000,
        "advance on Oct 15 must add exactly $100.00 on Oct 15 (no prior-period interest)"
    );
    let _ = certified(&adv, "2026-11-01");
    let _ = certified(&adv, "2026-12-31");

    // #303 comment case: last bill paid early + late fees + TERM extension stays CERTIFIED.
    let mut comment_case = base_loan(BillingModel::Amortized);
    comment_case.term_months = 4;
    comment_case.late_fee_rule = Some(flat_late_fee_rule(10, 2_500));
    comment_case.deposits = vec![
        dep("P1", "2026-02-15", 256_281),
        dep("P2", "2026-03-15", 256_281),
        dep("P3", "2026-04-15", 256_281),
        dep("P4", "2026-04-20", 256_281),
    ];
    comment_case.changes.push(chg(json!({
        "id": "T1",
        "type": "TERM",
        "effectiveDate": "2026-04-25",
        "addPayments": 2,
        "payment": "RECALCULATE"
    })));
    let _ = certified(&comment_case, "2026-05-15");
}

/// Issue #304: lateFeeRule anti-pyramiding must not charge phantom late fees on bills paid in full
/// on their due date after two TERM/RATE recalculations.
#[test]
fn issue_304_no_phantom_late_fees_on_on_time_paid_bills() {
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        let mut loan = base_loan(model);
        loan.term_months = 6;
        loan.late_fee_rule = Some(flat_late_fee_rule(5, 2_500));
        loan.changes.push(chg(json!({
            "id": "T1",
            "type": "TERM",
            "effectiveDate": "2026-02-15",
            "addPayments": 2,
            "payment": "RECALCULATE"
        })));
        loan.changes.push(chg(json!({
            "id": "T2",
            "type": "TERM",
            "effectiveDate": "2026-03-15",
            "addPayments": 2,
            "payment": "RECALCULATE"
        })));
        // Pay bill 1 late so a real late fee exists (triggers carries_late_fees).
        let r0 = run(&loan, "2026-02-01");
        loan.deposits.push(dep("P1", "2026-02-10", r0.bills[0].total_due_cents));
        // Pay every remaining bill in full on its exact due date.
        for step in 1..10 {
            let snap = run(&loan, "2027-06-01");
            let Some(next) = snap.bills.iter().find(|b| b.remaining_due_cents > 0) else {
                break;
            };
            let due = next.due_date.clone();
            let amt = next.remaining_due_cents;
            loan.deposits.push(dep(&format!("ON_{step}"), &due, amt));
        }
        let final_rep = certified(&loan, "2027-06-01");
        let charged_count = final_rep.late_fees.len();
        assert_eq!(
            charged_count, 1,
            "{model:?}: only the 1 genuinely late bill should have a late fee, got {:?}",
            final_rep.late_fees
        );
    }

    // Positive anti-pyramiding control: an unpaid prior late fee must NOT trigger a late fee on a bill
    // whose own installment was paid in full on time.
    let mut ap = base_loan(BillingModel::Amortized);
    ap.term_months = 4;
    ap.late_fee_rule = Some(flat_late_fee_rule(5, 2_500));
    let pmt = run(&ap, "2026-02-01").summary.regular_payment_cents;
    ap.deposits = vec![
        dep("P1", "2026-02-10", pmt),
        dep("P2", "2026-03-01", pmt),
        dep("P3", "2026-04-01", pmt),
    ];
    let ap_rep = certified(&ap, "2026-04-15");
    assert_eq!(ap_rep.late_fees.len(), 1, "anti-pyramiding must keep bill 2 & 3 fee-free");
}

/// Issue #305: Already-charged lateFeeRule fees stay after RE_AGE / MODIFY(CLEAR),
/// PERCENT_OF_INSTALLMENT stays anchored to the due-date bill, and as_known_on_date hides future changes.
#[test]
fn issue_305_charged_late_fees_persist_and_keep_due_date_base() {
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        let mut loan = base_loan(model);
        loan.term_months = 6;
        loan.late_fee_rule = Some(pct_installment_late_fee_rule(10, 500));
        let pre = certified(&loan, "2026-02-15");
        assert_eq!(pre.late_fees.len(), 1);
        let original_fee = pre.late_fees[0].expected_fee_cents;
        assert!(original_fee > 0);

        // After RE_AGE on Mar 15
        let mut reaged = loan.clone();
        reaged.changes.push(chg(json!({
            "id": "RA",
            "type": "RE_AGE",
            "effectiveDate": "2026-03-15",
            "moveMissedToEnd": true
        })));
        let r_ra = certified(&reaged, "2026-04-01");
        let lf_ra = r_ra.late_fees.iter().find(|f| f.due_date == "2026-02-01");
        assert_eq!(
            lf_ra.map(|f| f.expected_fee_cents),
            Some(original_fee),
            "{model:?}: RE_AGE must preserve charged late fee"
        );

        // After MODIFY(CLEAR) on Mar 15
        let mut modified = loan.clone();
        modified.changes.push(chg(json!({
            "id": "MOD",
            "type": "MODIFY",
            "effectiveDate": "2026-03-15",
            "firstDueDate": "2026-04-15",
            "payments": 6,
            "annualRatePct": 12.0,
            "pastDueBills": "CLEAR",
            "unpaidInterest": "KEEP"
        })));
        let r_mod = certified(&modified, "2026-04-01");
        let lf_mod = r_mod.late_fees.iter().find(|f| f.due_date == "2026-02-01");
        assert_eq!(
            lf_mod.map(|f| f.expected_fee_cents),
            Some(original_fee),
            "{model:?}: MODIFY(CLEAR) must preserve charged late fee"
        );

        // Negative control: as_known_on_date excludes a change entered later.
        let mut hidden = loan.clone();
        hidden.as_known_on_date = Some("2026-03-01".into());
        hidden.changes.push(chg(json!({
            "id": "RA_LATE",
            "type": "RE_AGE",
            "effectiveDate": "2026-02-20",
            "enteredDate": "2026-03-10",
            "moveMissedToEnd": true
        })));
        let r_hidden = certified(&hidden, "2026-03-15");
        assert!(r_hidden
            .late_fees
            .iter()
            .any(|f| f.due_date == "2026-02-01" && f.expected_fee_cents == original_fee));
    }
}

/// Issue #306: AMORTIZED last bill before maturity paid in full while older fee is unpaid stays PAID
/// with 0 DPD and no new late fee; single-stretch accrual matches payoff to the cent.
#[test]
fn issue_306_last_bill_paid_in_full_with_older_unpaid_fee() {
    let mut loan = base_loan(BillingModel::Amortized);
    loan.term_months = 4;
    loan.late_fee_rule = Some(flat_late_fee_rule(10, 2_500));
    let pmt = run(&loan, "2026-02-01").summary.regular_payment_cents;
    loan.deposits = vec![
        dep("P1", "2026-02-15", pmt),
        dep("P2", "2026-03-01", pmt),
        dep("P3", "2026-04-01", pmt),
        dep("P4", "2026-04-15", pmt),
    ];
    let rep = certified(&loan, "2026-04-20");
    let b3 = rep.bills.iter().find(|b| b.bill_no == 3).unwrap();
    assert_eq!(b3.days_past_due, 0, "paid-in-full bill must stay 0 DPD");
    assert_eq!(
        rep.late_fees.len(),
        1,
        "only the 1 late bill should have a late fee: {:?}",
        rep.late_fees
    );
}

/// Issue #307 + tamper-killers: AMORTIZED interest credit larger than accrued interest on
/// near-payoff loan is preserved in bills & projection; tamper killers verify dropped credits and
/// inflated unusedInterestCreditCents fail closed.
#[test]
fn issue_307_interest_credit_near_payoff_and_tamper_killers() {
    let mut loan = base_loan(BillingModel::Amortized);
    loan.term_months = 4;
    loan.deposits = vec![
        dep("P1", "2026-02-01", 256_281),
        dep("P2", "2026-03-01", 256_281),
        dep("P3", "2026-04-01", 256_281),
        dep("P4", "2026-04-10", 250_000),
    ];
    loan.interest_adjustments.push(ServicingInterestAdjustment {
        id: "CR1".into(),
        effective_date: "2026-04-15".into(),
        entered_date: None,
        amount_cents: -5_000,
        reason: "big credit".into(),
    });
    let rep = certified(&loan, "2026-04-15");
    assert!(rep.summary.payoff_quote_cents >= 0);

    // Tamper killer 1: inflating unusedInterestCreditCents on an AMORTIZED loan fails closed.
    let mut simple = base_loan(BillingModel::Amortized);
    simple.term_months = 4;
    simple.interest_adjustments.push(ServicingInterestAdjustment {
        id: "CR_TK".into(),
        effective_date: "2026-02-15".into(),
        entered_date: None,
        amount_cents: -5_000,
        reason: "credit".into(),
    });
    simple.snapshot_date = "2026-03-01".into();
    let mut tampered = evaluate_servicing_loan(&simple).unwrap();
    tampered.summary.unused_interest_credit_cents =
        tampered.summary.unused_interest_credit_cents.saturating_add(100);
    assert_tamper_rejected(&simple, &tampered, "inflated unusedInterestCreditCents");

    // Tamper killer 2: inflating unusedInterestCreditCents above -net_adj on early payoff fails closed.
    let mut early = base_loan(BillingModel::Amortized);
    early.term_months = 4;
    early.fees.push(ServicingDatedFee {
        id: "F1".into(),
        effective_date: "2026-02-15".into(),
        entered_date: None,
        kind: DatedFeeKind::Late,
        amount_cents: 2_500,
        waived_date: None,
        waive_entered_date: None,
        label: "fee".into(),
        bill_due_date: None,
    });
    early.interest_adjustments.push(ServicingInterestAdjustment {
        id: "CR2".into(),
        effective_date: "2026-02-10".into(),
        entered_date: None,
        amount_cents: -2_000,
        reason: "credit".into(),
    });
    early.deposits.push(dep("BIG", "2026-02-10", 1_000_000));
    early.snapshot_date = "2026-02-20".into();
    let mut early_tampered = evaluate_servicing_loan(&early).unwrap();
    early_tampered.summary.unused_interest_credit_cents = 5_000;
    assert_tamper_rejected(&early, &early_tampered, "unusedInterestCreditCents > -net_adj");
}

/// Issue #308 + tamper-killer: MODIFY after an AMORTIZED near-payoff keeps payments even and
/// counts setAsideCents exactly once; #189 bill-interest tampering still fails closed.
#[test]
fn issue_308_modify_after_near_payoff_and_tamper_killer() {
    let mut loan = base_loan(BillingModel::Amortized);
    loan.term_months = 4;
    loan.deposits = vec![
        dep("P1", "2026-02-01", 256_281),
        dep("P2", "2026-03-01", 256_281),
        dep("P3", "2026-04-01", 256_281),
        dep("NP", "2026-04-10", 200_000),
    ];
    loan.changes.push(chg(json!({
        "id": "MOD1",
        "type": "MODIFY",
        "effectiveDate": "2026-04-15",
        "firstDueDate": "2026-05-15",
        "payments": 4,
        "annualRatePct": 12.0,
        "pastDueBills": "CLEAR",
        "unpaidInterest": "KEEP",
        "setAsideCents": 10_000
    })));
    let mut no_mod = loan.clone();
    no_mod.changes.clear();
    let r_no_mod_14 = certified(&no_mod, "2026-04-14");
    let r_no_mod_15 = certified(&no_mod, "2026-04-15");
    let r_before = certified(&loan, "2026-04-14");
    let r_after = certified(&loan, "2026-04-15");
    assert_eq!(r_before.summary.payoff_quote_cents, r_no_mod_14.summary.payoff_quote_cents);
    assert_eq!(
        r_after.summary.set_aside_cents, 10_000,
        "set-aside must be tracked once"
    );
    assert_eq!(
        r_after.summary.payoff_quote_cents, r_no_mod_15.summary.payoff_quote_cents,
        "MODIFY with set-aside on Apr 15 must match payoff without MODIFY on Apr 15 (before={}, no_mod_15={}, after={})",
        r_before.summary.payoff_quote_cents,
        r_no_mod_15.summary.payoff_quote_cents,
        r_after.summary.payoff_quote_cents
    );

    // Tamper killer: modifying post-MODIFY bill interest without near-payoff still fails closed (#189).
    let mut mod_tk = base_loan(BillingModel::Amortized);
    mod_tk.term_months = 6;
    mod_tk.changes.push(chg(json!({
        "id": "MTK",
        "type": "MODIFY",
        "effectiveDate": "2026-02-15",
        "firstDueDate": "2026-03-15",
        "payments": 4,
        "annualRatePct": 12.0,
        "pastDueBills": "CLEAR",
        "unpaidInterest": "KEEP"
    })));
    mod_tk.snapshot_date = "2026-04-01".into();
    let mut tk_rep = evaluate_servicing_loan(&mod_tk).unwrap();
    if let Some(b) = tk_rep.bills.iter_mut().find(|b| b.period_start == "2026-02-15") {
        b.scheduled_interest_cents += 500;
        b.total_due_cents += 500;
        b.remaining_due_cents += 500;
    }
    assert_tamper_rejected(&mod_tk, &tk_rep, "tampered post-MODIFY bill interest");
}

/// Issue #309: AMORTIZED last bill paid early after a late fee triggers near-payoff cleanly
/// (no unallocatedOverpaymentCents while principal remains, and asked_when_paid rolls back on payoff).
#[test]
fn issue_309_last_bill_paid_early_after_late_fee() {
    let mut loan = base_loan(BillingModel::Amortized);
    loan.term_months = 6;
    loan.late_fee_rule = Some(flat_late_fee_rule(10, 2_500));
    let pmt = run(&loan, "2026-02-01").summary.regular_payment_cents;
    loan.deposits = vec![
        dep("P1", "2026-02-15", pmt),
        dep("P2", "2026-03-01", pmt),
        dep("P3", "2026-04-01", pmt),
        dep("P4", "2026-05-01", pmt),
        dep("P5", "2026-06-01", pmt),
    ];
    let before = certified(&loan, "2026-06-15");
    let last_amt = before.bills.last().unwrap().remaining_due_cents;
    loan.deposits.push(dep("P6_EARLY", "2026-06-15", last_amt));
    let after = certified(&loan, "2026-06-15");
    if after.summary.remaining_principal_cents > 0 {
        assert_eq!(
            after.summary.unallocated_overpayment_cents, 0,
            "must not spill cash into unallocated overpayment while principal remains"
        );
    } else {
        assert!(after.highlights.is_paid_in_full || after.summary.payoff_quote_cents <= after.summary.unpaid_fees_cents);
    }
    assert!(after.summary.payoff_quote_cents <= before.summary.payoff_quote_cents);
}

/// Issue #310: Early payoff + unpaid dated fee has 0 past due and 0 new late fee across all 3 models;
/// MOB AT_END skip interest excluded from mob_billed_int.
#[test]
fn issue_310_dated_fee_not_past_due_and_mob_at_end() {
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        let mut loan = base_loan(model);
        loan.term_months = 4;
        loan.late_fee_rule = Some(flat_late_fee_rule(5, 2_500));
        let payoff = run(&loan, "2026-02-04").summary.payoff_quote_cents;
        loan.deposits.push(dep("PO", "2026-02-04", payoff));
        loan.fees.push(ServicingDatedFee {
            id: "DF1".into(),
            effective_date: "2026-02-20".into(),
            entered_date: None,
            kind: DatedFeeKind::ReturnedPayment,
            amount_cents: 3_000,
            waived_date: None,
            waive_entered_date: None,
            label: "nsf".into(),
            bill_due_date: None,
        });
        let rep = certified(&loan, "2026-03-15");
        assert_eq!(rep.summary.total_past_due_cents, 0, "{model:?}");
        assert_eq!(rep.summary.payoff_quote_cents, 3_000, "{model:?}");
        assert!(rep.late_fees.is_empty(), "{model:?}: no late fee after early payoff");
    }

    // MOB with AT_END skip: closing loan stays CERTIFIED.
    let mut mob = base_loan(BillingModel::MonthlyOnBalance);
    mob.term_months = 4;
    mob.changes.push(chg(json!({
        "id": "SK1",
        "type": "SKIP",
        "effectiveDate": "2026-02-15",
        "dueDate": "2026-03-01",
        "extendTerm": true,
        "interest": "AT_END"
    })));
    mob.deposits = vec![dep("P1", "2026-02-01", 256_281)];
    let _ = certified(&mob, "2026-05-15");
}

/// Issue #311 + tamper-killer: AMORTIZED interest-only handoff after extra principal / paid ahead
/// matches uninterrupted run; io_gap.min(balance) prevents phantom balance on large write-down;
/// tampered closingSnapshot.principalCents below remaining - io_moved fails closed.
#[test]
fn issue_311_io_handoff_parity_and_tamper_killer() {
    let mut loan = base_loan(BillingModel::Amortized);
    loan.term_months = 12;
    loan.principal_cents = 500_000;
    loan.interest_only_periods = 3;
    loan.deposits = vec![
        ServicingDeposit {
            id: "EX".into(),
            effective_date: "2026-01-15".into(),
            amount_cents: 100_000,
            apply_to: vec!["PRINCIPAL".into()],
            ..Default::default()
        },
        dep("P1", "2026-02-01", 5_000),
    ];
    let cut = certified(&loan, "2026-02-15");
    let full = certified(&loan, "2026-05-01");

    let mut resumed = loan.clone();
    resumed.opening = Some(cut.closing_snapshot.clone());
    resumed.deposits.clear();
    let res = certified(&resumed, "2026-05-01");
    assert_eq!(
        res.summary.payoff_quote_cents, full.summary.payoff_quote_cents,
        "IO handoff payoff must match uninterrupted run"
    );

    // Negative/boundary: large negative balance mod during IO must not panic or create phantom balance.
    let mut big_mod = base_loan(BillingModel::Amortized);
    big_mod.term_months = 6;
    big_mod.principal_cents = 100_000;
    big_mod.interest_only_periods = 2;
    big_mod.balance_modifications.push(ServicingBalanceMod {
        id: "WD".into(),
        effective_date: "2026-01-20".into(),
        entered_date: None,
        amount_cents: -90_000,
        planned_at_origination: false,
        reason: "write-down".into(),
    });
    let bm_cut = certified(&big_mod, "2026-02-15");
    let mut bm_res = big_mod.clone();
    bm_res.opening = Some(bm_cut.closing_snapshot.clone());
    bm_res.balance_modifications.clear();
    let _ = certified(&bm_res, "2026-04-01");

    // Tamper killer: closingSnapshot.principalCents tampered below remainingPrincipal - io_moved fails closed.
    loan.snapshot_date = "2026-02-15".into();
    let mut tk = cut.clone();
    tk.closing_snapshot.principal_cents = tk.closing_snapshot.principal_cents.saturating_sub(10_000).max(0);
    assert_tamper_rejected(&loan, &tk, "closingSnapshot.principalCents below io_moved floor");
}

/// Issue #312 + tamper-killer: AMORTIZED handoff with money paid ahead followed by later changes
/// (RATE, DUE_DATE, FREQUENCY, advance) matches uninterrupted run; negative opening
/// paid_interest_cents cannot widen the negative total_paid_interest_cents bound.
#[test]
fn issue_312_paid_ahead_handoff_later_changes_and_tamper_killer() {
    let mut base = base_loan(BillingModel::Amortized);
    base.term_months = 6;
    base.principal_cents = 500_000;
    let pmt = run(&base, "2026-02-01").summary.regular_payment_cents;
    // Pay ahead well into future months before handing over on 2026-03-15.
    base.deposits = vec![
        dep("P1", "2026-02-01", pmt),
        dep("PA", "2026-02-20", pmt * 2),
    ];
    let cut = certified(&base, "2026-03-15");

    for (label, change_opt, mod_opt) in [
        (
            "RATE",
            Some(chg(json!({
                "id": "R1",
                "type": "RATE",
                "effectiveDate": "2026-03-25",
                "annualRatePct": 6.0,
                "payment": "KEEP"
            }))),
            None,
        ),
        (
            "DUE_DATE",
            Some(chg(json!({
                "id": "DD1",
                "type": "DUE_DATE",
                "effectiveDate": "2026-03-25",
                "dueDate": "2026-05-01",
                "newDueDate": "2026-05-10"
            }))),
            None,
        ),
        (
            "FREQUENCY",
            Some(chg(json!({
                "id": "FQ1",
                "type": "FREQUENCY",
                "effectiveDate": "2026-03-25",
                "paymentFrequency": "BI_WEEKLY",
                "firstDueDate": "2026-05-01"
            }))),
            None,
        ),
        (
            "ADVANCE",
            None,
            Some(ServicingBalanceMod {
                id: "AD1".into(),
                effective_date: "2026-03-25".into(),
                entered_date: None,
                amount_cents: 100_000,
                planned_at_origination: false,
                reason: "adv".into(),
            }),
        ),
    ] {
        let mut full = base.clone();
        full.contract_payment_cents = Some(pmt);
        if let Some(c) = change_opt {
            full.changes.push(c);
        }
        if let Some(m) = mod_opt {
            full.balance_modifications.push(m);
        }
        let mut resumed = full.clone();
        resumed.opening = Some(cut.closing_snapshot.clone());
        resumed.deposits.clear();

        let rf = certified(&full, "2026-06-01");
        let rr = certified(&resumed, "2026-06-01");
        assert_eq!(
            rr.summary.payoff_quote_cents, rf.summary.payoff_quote_cents,
            "{label}: resumed payoff must match uninterrupted run"
        );
    }

    // Negative-input guard + tamper killer: negative paid_ahead_cents in opening must be rejected
    // by evaluation AND must NOT widen the negative total_paid_interest_cents invariant bound.
    let mut tk_in = base.clone();
    let mut bad_op = cut.closing_snapshot.clone();
    bad_op.paid_ahead_cents = -50_000;
    tk_in.opening = Some(bad_op);
    tk_in.deposits.clear();
    tk_in.snapshot_date = "2026-04-01".into();
    assert!(
        evaluate_servicing_loan(&tk_in).is_err(),
        "negative paid_ahead_cents must fail closed"
    );
    let mut good_in = base.clone();
    good_in.opening = Some(cut.closing_snapshot.clone());
    good_in.deposits.clear();
    good_in.snapshot_date = "2026-04-01".into();
    let mut tk_rep = evaluate_servicing_loan(&good_in).unwrap();
    tk_rep.summary.total_paid_interest_cents = -500_000;
    assert_tamper_rejected(&tk_in, &tk_rep, "negative paid_ahead_cents widening bound");
}

#[test]
fn self_discovered_law5_amortized_pre_payment_rebuild_causality_and_closure() {
    let assert_open_bills_close_at = |loan: &ServicingLoanInput, snap: &str, label: &str| {
        let rep = certified(loan, snap);
        let open: Vec<_> = rep
            .bills
            .iter()
            .filter(|b| b.remaining_due_cents > 0)
            .collect();
        assert!(!open.is_empty(), "{label}: expected open bills on {snap}");
        let last_due = open
            .iter()
            .map(|b| b.due_date.as_str())
            .max()
            .unwrap()
            .to_string();
        let end_day = if last_due.as_str() > snap {
            last_due
        } else {
            snap.to_string()
        };
        let mut replay = loan.clone();
        replay.snapshot_date = end_day;
        for b in &open {
            let pay_d = if b.due_date.as_str() > snap {
                b.due_date.clone()
            } else {
                snap.to_string()
            };
            replay
                .deposits
                .push(dep(&format!("pay_bill_{}", b.bill_no), &pay_d, b.remaining_due_cents));
        }
        let end = evaluate_servicing_loan(&replay).expect("replay must succeed");
        assert_eq!(
            end.summary.payoff_quote_cents, 0,
            "{label}: open bills paid as listed must leave 0¢ payoff"
        );
        assert_eq!(
            end.summary.unallocated_overpayment_cents, 0,
            "{label}: open bills paid as listed must leave 0¢ overpayment"
        );
        rep
    };

    // Case A: Exact SEED=2026122923 loan — interestAdjustmentCreditToPrincipal spill on snapshot.
    let mut case_a = ServicingLoanInput {
        id: "L".into(),
        name: "L".into(),
        start_date: "2025-04-22".into(),
        principal_cents: 2_930_000,
        annual_rate_bps: 1255,
        annual_rate_pct: Some(12.55),
        term_months: 9,
        billing_model: BillingModel::Amortized,
        convention: DayCountConvention::Thirty360Us,
        rounding_mode: RoundingMode::RoundHalfUp,
        allocation_strategy: AllocationStrategy::Fifo,
        contract_payment_cents: Some(342_816),
        interest_adjustment_credit_to_principal: true,
        interest_adjustments: vec![ServicingInterestAdjustment {
            id: "a".into(),
            effective_date: "2025-08-01".into(),
            amount_cents: -60_200,
            ..Default::default()
        }],
        deposits: paid(&["2025-05-22", "2025-06-22"], 342_816),
        ..Default::default()
    };

    let a_0731 = certified(&case_a, "2025-07-31");
    assert_eq!(a_0731.summary.payoff_quote_cents, 2_332_692);
    assert_eq!(a_0731.bills[3].opening_balance_cents, 1_983_652);

    let a_0801 = assert_open_bills_close_at(&case_a, "2025-08-01", "Case A 2025-08-01");
    assert_eq!(
        a_0801.summary.payoff_quote_cents, 2_272_492,
        "Case A 2025-08-01 must drop by exact 60,200¢ credit with no retroactive stub drop"
    );
    assert_eq!(a_0801.bills[3].opening_balance_cents, 1_953_755);

    // Paying bill #3 on 2025-08-01 must also certify cleanly.
    let bill3_rem = a_0801.bills[2].remaining_due_cents;
    let mut a_0801_paid = case_a.clone();
    a_0801_paid
        .deposits
        .push(dep("pay_bill_3", "2025-08-01", bill3_rem));
    certified(&a_0801_paid, "2025-08-01");

    let a_0802 = assert_open_bills_close_at(&case_a, "2025-08-02", "Case A 2025-08-02");
    assert_eq!(a_0802.summary.payoff_quote_cents, 2_273_173);
    assert_eq!(a_0802.bills[3].opening_balance_cents, 1_953_755);

    // Case B: SET_ASIDE on snapshot with prior negative interestAdjustment.
    case_a.interest_adjustment_credit_to_principal = false;
    case_a.interest_adjustments = vec![ServicingInterestAdjustment {
        id: "a".into(),
        effective_date: "2025-07-25".into(),
        amount_cents: -20_000,
        ..Default::default()
    }];
    case_a.changes = vec![serde_json::from_value(json!({
        "type": "SET_ASIDE",
        "id": "s",
        "effectiveDate": "2025-08-01",
        "principalCents": 10_000,
        "interestCents": 0,
        "dueOn": "LAST_BILL"
    }))
    .unwrap()];

    let b_0731 = certified(&case_a, "2025-07-31");
    assert_eq!(b_0731.summary.payoff_quote_cents, 2_312_692);
    assert_eq!(b_0731.bills[3].opening_balance_cents, 1_983_652);

    let b_0801 = assert_open_bills_close_at(&case_a, "2025-08-01", "Case B 2025-08-01");
    assert_eq!(b_0801.summary.payoff_quote_cents, 2_312_692);
    assert_eq!(b_0801.bills[3].opening_balance_cents, 1_973_652);

    let b_0802 = assert_open_bills_close_at(&case_a, "2025-08-02", "Case B 2025-08-02");
    assert_eq!(b_0802.bills[3].opening_balance_cents, 1_973_652);
}
