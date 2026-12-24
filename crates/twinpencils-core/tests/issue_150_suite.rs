//! Regression suite for Issue #150:
//! 1. Unused interest credit (`interestAdjustments < 0` or `FORGIVE` interest or negative opening)
//!    must count at payoff quote and closing payoff across all three billing models without altering
//!    open-loan accrual basis or signed `closingSnapshot.unpaidInterestCents`.
//! 2. Same-day event ordering in `AMORTIZED`: `interestAdjustments` (step 5) apply before `deposits` (step 6).

use twinpencils_core::calendar::DayCountConvention;
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{
    evaluate_servicing_loan, generate_payoff_schedule, month_end_totals, AllocationStrategy,
    BillingModel, MonthEndTotalsInput, ServicingChange, ServicingDatedFee, ServicingDeposit,
    ServicingEvaluationReport, ServicingInterestAdjustment, ServicingLoanInput,
};

const MODELS: [BillingModel; 3] = [
    BillingModel::DailySimpleInterest,
    BillingModel::MonthlyOnBalance,
    BillingModel::Amortized,
];

fn pay(day: &str, cents: i64) -> ServicingDeposit {
    ServicingDeposit {
        id: format!("paid {day}"),
        effective_date: day.into(),
        amount_cents: cents,
        ..Default::default()
    }
}

/// $10,000.00 at 12% for 12 months from January 1, 30/360. On January 25 there is 24 days of interest: $80.00.
fn simple(model: BillingModel, day: &str, deposits: &[ServicingDeposit]) -> ServicingLoanInput {
    ServicingLoanInput {
        id: "simple".into(),
        name: "simple".into(),
        start_date: "2026-01-01".into(),
        snapshot_date: day.into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1200,
        annual_rate_pct: Some(12.0),
        term_months: 12,
        billing_model: model,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfUp,
        deposits: deposits.to_vec(),
        ..Default::default()
    }
}

fn credit(mut loan: ServicingLoanInput, day: &str, cents: i64) -> ServicingLoanInput {
    loan.interest_adjustments = vec![ServicingInterestAdjustment {
        id: "credit".into(),
        effective_date: day.into(),
        amount_cents: -cents,
        ..Default::default()
    }];
    loan
}

fn forgive(mut loan: ServicingLoanInput, day: &str, cents: i64) -> ServicingLoanInput {
    loan.changes = vec![ServicingChange::Forgive {
        id: "forgive".into(),
        effective_date: day.into(),
        entered_date: None,
        principal_cents: 0,
        interest_cents: cents,
        fees_cents: 0,
        forgive_remaining: false,
        reason: String::new(),
    }];
    loan
}

type Way = fn(ServicingLoanInput, &str, i64) -> ServicingLoanInput;
const WAYS: [(&str, Way); 2] = [("interest_adjustments", credit), ("FORGIVE", forgive)];

fn run(loan: ServicingLoanInput) -> ServicingEvaluationReport {
    evaluate_servicing_loan(&loan).unwrap()
}

fn owed(loan: ServicingLoanInput) -> i64 {
    run(loan).summary.payoff_quote_cents
}

fn result(loan: ServicingLoanInput) -> (i64, i64) {
    let r = run(loan);
    (
        r.summary.payoff_quote_cents,
        r.summary.unallocated_overpayment_cents,
    )
}

#[test]
fn issue_150_1_credit_is_worth_its_full_amount() {
    for model in MODELS {
        for (name, give) in WAYS {
            let loan = simple(model, "2026-01-26", &[pay("2026-01-25", 1_050_000)]);
            assert_eq!(result(loan.clone()), (0, 42_000), "{model:?} without a credit");
            let with_cr = give(loan, "2026-01-20", 15_000);
            let r = run(with_cr.clone());
            assert_eq!(r.warnings.len(), 0, "{model:?}, {name}: unexpected warning {:?}", r.warnings);
            let worth = r.summary.unallocated_overpayment_cents - 42_000;
            assert_eq!(worth, 15_000, "{model:?}, {name}: what the $150.00 credit was worth");
            assert_eq!(r.summary.unused_interest_credit_cents, 7_000, "{model:?}, {name}");
            assert_eq!(r.summary.total_paid_principal_cents, 1_000_000, "{model:?}, {name}");
            assert_eq!(r.summary.total_paid_interest_cents, -7_000, "{model:?}, {name}");
            assert_eq!(
                certify_servicing_loan(&with_cr).unwrap().status,
                "CERTIFIED",
                "{model:?}, {name}"
            );
        }
    }
}

#[test]
fn issue_150_2_same_day_credit_comes_before_payment_in_all_models() {
    for model in MODELS {
        for (day, day_before, cents) in [
            ("2026-02-01", "2026-01-31", 88_849),
            ("2026-01-25", "2026-01-24", 1_000_000),
        ] {
            let on = |d: &str| {
                let loan = credit(simple(model, day, &[pay(day, cents)]), d, 15_000);
                let q = owed(loan.clone());
                assert_eq!(certify_servicing_loan(&loan).unwrap().status, "CERTIFIED");
                q
            };
            assert_eq!(on(day), on(day_before), "{model:?}, paid {day}");
        }
    }
}

#[test]
fn issue_150_3_unused_credit_comes_off_payoff_and_leaves_exact_overpayment() {
    for model in MODELS {
        for (name, give) in WAYS {
            let quote_loan = give(simple(model, "2026-01-25", &[]), "2026-01-20", 15_000);
            let qrep = run(quote_loan.clone());
            assert_eq!(qrep.summary.payoff_quote_cents, 993_000, "{model:?}, {name}, quote");
            assert_eq!(qrep.summary.remaining_principal_cents, 1_000_000, "{model:?}, {name}");
            assert_eq!(qrep.summary.accrued_interest_to_snapshot_cents, 0, "{model:?}, {name}");
            assert_eq!(qrep.summary.unused_interest_credit_cents, 7_000, "{model:?}, {name}");
            // DSI carries net -7000; MOB carries billed -15000 + stub 8000; AMORTIZED carries billed -15000
            // with interest_charged_through = 2026-01-01 so handoff recomputes the +8000 stub cleanly.
            if model == BillingModel::Amortized {
                assert_eq!(qrep.closing_snapshot.unpaid_interest_cents, -15_000, "{model:?}, {name}");
                assert_eq!(
                    qrep.closing_snapshot.interest_charged_through.as_deref(),
                    Some("2026-01-01"),
                    "{model:?}, {name}"
                );
            } else {
                assert_eq!(
                    qrep.closing_snapshot.unpaid_interest_cents
                        + qrep.closing_snapshot.accrued_since_due_date_cents,
                    -7_000,
                    "{model:?}, {name}"
                );
            }
            assert_eq!(certify_servicing_loan(&quote_loan).unwrap().status, "CERTIFIED");

            for (cents, over) in [(993_000, 0), (1_000_000, 7_000), (1_010_000, 17_000)] {
                let loan = give(
                    simple(model, "2026-01-26", &[pay("2026-01-25", cents)]),
                    "2026-01-20",
                    15_000,
                );
                assert_eq!(result(loan.clone()), (0, over), "{model:?}, {name}, {cents} cents paid");
                assert_eq!(certify_servicing_loan(&loan).unwrap().status, "CERTIFIED");
            }
        }
    }
}

#[test]
fn issue_150_4_everyday_loan_month_of_interest_given_back_then_refinanced() {
    let deposits: Vec<_> = [
        "2025-10-15",
        "2025-11-15",
        "2025-12-15",
        "2026-01-15",
        "2026-02-15",
    ]
    .iter()
    .map(|d| pay(d, 38_441))
    .collect();
    let everyday = ServicingLoanInput {
        id: "everyday".into(),
        name: "everyday".into(),
        start_date: "2025-09-15".into(),
        principal_cents: 1_420_000,
        annual_rate_bps: 1349,
        annual_rate_pct: Some(13.49),
        term_months: 48,
        contract_payment_cents: Some(38_441),
        convention: DayCountConvention::Actual365,
        ..simple(BillingModel::DailySimpleInterest, "2026-02-27", &deposits)
    };
    assert_eq!(owed(everyday.clone()), 1_305_501 + 5_790);
    let with_cr = credit(everyday, "2026-02-20", 15_744);
    assert_eq!(owed(with_cr.clone()), 1_305_501 + 5_790 - 15_744);
    assert_eq!(certify_servicing_loan(&with_cr).unwrap().status, "CERTIFIED");
}

#[test]
fn issue_150_5_keep_small_credit_below_interest_owed() {
    for model in MODELS {
        assert_eq!(
            owed(credit(simple(model, "2026-01-25", &[]), "2026-01-20", 5_000)),
            1_003_000,
            "{model:?}"
        );
        let loan = credit(
            simple(model, "2026-01-26", &[pay("2026-01-25", 1_003_000)]),
            "2026-01-20",
            5_000,
        );
        assert_eq!(result(loan.clone()), (0, 0), "{model:?}");
        assert_eq!(certify_servicing_loan(&loan).unwrap().status, "CERTIFIED");
    }
}

#[test]
fn issue_150_6_keep_open_loan_later_interest_uses_credit() {
    for (model, interest) in MODELS.into_iter().zip([24_667, 24_667, 23_139]) {
        let loan = credit(simple(model, "2026-03-15", &[]), "2026-01-20", 15_000);
        assert_eq!(owed(loan.clone()), 1_000_000 + interest - 15_000, "{model:?}");
        assert_eq!(certify_servicing_loan(&loan).unwrap().status, "CERTIFIED");
    }
}

#[test]
fn issue_150_7_keep_post_payoff_credit_emits_warning() {
    for model in MODELS {
        let r = run(credit(
            simple(model, "2026-01-27", &[pay("2026-01-25", 1_008_000)]),
            "2026-01-26",
            15_000,
        ));
        assert_eq!(
            r.warnings.iter().map(|w| w.code.as_str()).collect::<Vec<_>>(),
            ["POST_PAYOFF_INTEREST_CREDIT"],
            "{model:?}"
        );
    }
}

#[test]
fn issue_150_8_certificate_passes_across_all_models() {
    for model in MODELS {
        for deposits in [
            vec![],
            vec![pay("2026-01-25", 993_000)],
            vec![pay("2026-01-25", 1_010_000)],
        ] {
            let loan = credit(simple(model, "2026-01-26", &deposits), "2026-01-20", 15_000);
            assert_eq!(
                certify_servicing_loan(&loan).unwrap().status,
                "CERTIFIED",
                "{model:?}"
            );
        }
    }
}

#[test]
fn issue_150_payoff_schedule_handoff_fees_overflow_and_month_end() {
    for model in MODELS {
        // 1. generate_payoff_schedule matches evaluate_servicing_loan with pre-`from` credit
        let base = credit(simple(model, "2026-01-25", &[]), "2026-01-20", 15_000);
        let sched = generate_payoff_schedule(&base, "2026-01-25", "2026-01-27").unwrap();
        assert_eq!(sched.days[0].payoff_quote_cents, 993_000, "{model:?} sched day 0");

        // 2. closingSnapshot -> opening handoff on 2026-01-25 preserves credit both for payoff AND open continuation
        let snap_rep = run(base.clone());
        let mut h_pay = simple(model, "2026-01-25", &[pay("2026-01-25", 993_000)]);
        h_pay.opening = Some(snap_rep.closing_snapshot.clone());
        let h_pay_rep = run(h_pay.clone());
        assert_eq!(h_pay_rep.summary.payoff_quote_cents, 0, "{model:?} handoff pay");
        assert_eq!(
            h_pay_rep.summary.unallocated_overpayment_cents, 0,
            "{model:?} handoff pay over"
        );
        assert_eq!(
            certify_servicing_loan(&h_pay).unwrap().status,
            "CERTIFIED",
            "{model:?} handoff pay cert"
        );

        let mut h_open = simple(model, "2026-03-15", &[]);
        h_open.opening = Some(snap_rep.closing_snapshot);
        let one_piece_open = run(credit(simple(model, "2026-03-15", &[]), "2026-01-20", 15_000));
        assert_eq!(
            run(h_open).summary.payoff_quote_cents,
            one_piece_open.summary.payoff_quote_cents,
            "{model:?} handoff open continuity"
        );

        // 3. Unpaid fees remain owed (credit floors at unpaidFeesCents)
        let mut with_fee = credit(simple(model, "2026-01-25", &[]), "2026-01-20", 15_000);
        with_fee.fees = vec![ServicingDatedFee {
            id: "fee1".into(),
            effective_date: "2026-01-10".into(),
            amount_cents: 5_000,
            label: "Late Fee".into(),
            ..Default::default()
        }];
        let fee_rep = run(with_fee.clone());
        assert_eq!(fee_rep.summary.payoff_quote_cents, 998_000, "{model:?} fee quote");
        assert_eq!(certify_servicing_loan(&with_fee).unwrap().status, "CERTIFIED");

        let mut big_cr_fee = simple(model, "2026-01-25", &[]);
        big_cr_fee.principal_cents = 10_000; // $100.00 principal, $0.80 interest
        big_cr_fee.fees = vec![ServicingDatedFee {
            id: "fee1".into(),
            effective_date: "2026-01-10".into(),
            amount_cents: 5_000,
            label: "Late Fee".into(),
            ..Default::default()
        }];
        big_cr_fee = credit(big_cr_fee, "2026-01-20", 15_000);
        let big_rep = run(big_cr_fee.clone());
        assert_eq!(big_rep.summary.payoff_quote_cents, 5_000, "{model:?} floored at fees");
        assert!(
            big_rep
                .warnings
                .iter()
                .any(|w| w.code == "INTEREST_CREDIT_EXCEEDS_BALANCE"),
            "{model:?} expected INTEREST_CREDIT_EXCEEDS_BALANCE warning"
        );
        assert_eq!(certify_servicing_loan(&big_cr_fee).unwrap().status, "CERTIFIED");

        // 4. monthEndTotals telescopes cleanly across open credit + payoff
        let paid_loan = credit(
            simple(model, "2026-01-31", &[pay("2026-01-25", 993_000)]),
            "2026-01-20",
            15_000,
        );
        let me = month_end_totals(&MonthEndTotalsInput {
            loan: paid_loan,
            from: "2026-01-22".into(),
            through: "2026-01-31".into(),
            entered_through: None,
        })
        .unwrap();
        assert_eq!(
            me.interest.opening_cents + me.interest.corrections.net_change_cents + me.interest.activity.net_change_cents,
            me.interest.closing_cents,
            "{model:?} monthEndTotals interest telescopes"
        );
        assert_eq!(
            me.principal.opening_cents + me.principal.corrections.net_change_cents + me.principal.activity.net_change_cents,
            me.principal.closing_cents,
            "{model:?} monthEndTotals principal telescopes"
        );
    }
}

#[test]
fn issue_150_partial_payment_preserves_open_accrual_basis() {
    for (model, exp_credit) in [
        (BillingModel::DailySimpleInterest, 6_833),
        (BillingModel::MonthlyOnBalance, 5_000), // WHOLE partial-month stub charges $100.00 -> -$150 + $100 = -$50
    ] {
        let partial = credit(
            simple(model, "2026-01-26", &[pay("2026-01-25", 500_000)]),
            "2026-01-20",
            15_000,
        );
        let r = run(partial.clone());
        assert_eq!(r.summary.remaining_principal_cents, 500_000, "{model:?}");
        assert_eq!(r.summary.accrued_interest_to_snapshot_cents, 0, "{model:?}");
        assert_eq!(
            r.closing_snapshot.unpaid_interest_cents
                + r.closing_snapshot.accrued_since_due_date_cents,
            -exp_credit,
            "{model:?}"
        );
        assert_eq!(r.summary.unused_interest_credit_cents, exp_credit, "{model:?}");
        assert_eq!(r.summary.payoff_quote_cents, 500_000 - exp_credit, "{model:?}");
        assert_eq!(certify_servicing_loan(&partial).unwrap().status, "CERTIFIED");
    }
}

#[test]
fn issue_150_tamper_killers_reject_dropped_credit_and_negative_paid_int() {
    // 1. Simulated v0.11.0 dropped-credit open quote must fail verify_servicing_report_invariants
    for model in MODELS {
        let loan = credit(simple(model, "2026-01-25", &[]), "2026-01-20", 15_000);
        let mut tampered = run(loan.clone());
        tampered.summary.payoff_quote_cents = 1_000_000;
        tampered.summary.unused_interest_credit_cents = 0;
        let cert = verify_servicing_report_invariants(&loan, &tampered).unwrap();
        assert_eq!(
            cert.status, "INVARIANT_FAILED",
            "{model:?} tamper open dropped credit must fail"
        );
    }

    // 2. Negative totalPaidInterestCents without unusedInterestCreditCents must fail closed
    let clean = simple(BillingModel::DailySimpleInterest, "2026-01-26", &[pay("2026-01-25", 1_008_000)]);
    let mut tampered = run(clean.clone());
    tampered.summary.total_paid_interest_cents = -100;
    let cert = verify_servicing_report_invariants(&clean, &tampered).unwrap();
    assert_eq!(cert.status, "INVARIANT_FAILED");

    // 3. Simulated v0.11.0 closing payoff that drops negative interest credit on DSI & MOB must fail closed
    for model in [BillingModel::DailySimpleInterest, BillingModel::MonthlyOnBalance] {
        let loan = credit(
            simple(model, "2026-01-26", &[pay("2026-01-25", 1_050_000)]),
            "2026-01-20",
            15_000,
        );
        let mut tampered = run(loan.clone());
        tampered.deposit_traces[0].allocated_interest_cents = 0;
        tampered.deposit_traces[0].unallocated_excess_cents = 50_000;
        tampered.summary.total_paid_interest_cents = 0;
        tampered.summary.unused_interest_credit_cents = 0;
        tampered.summary.unallocated_overpayment_cents = 50_000;
        tampered.highlights.overpayment_cents = 50_000;
        let cert = verify_servicing_report_invariants(&loan, &tampered).unwrap();
        assert_eq!(
            cert.status, "INVARIANT_FAILED",
            "{model:?} tamper closing dropped credit must fail"
        );
    }
}

#[test]
fn issue_150_randomized_excess_interest_credit_sweep() {
    let mut seed: u64 = 0x1500_2026_1224;
    let mut next_u64 = || {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        seed
    };

    for i in 0..60 {
        let model = MODELS[i % 3];
        let principal = 500_000 + ((next_u64() % 1_500_000) as i64);
        let rate_bps = 400 + ((next_u64() % 1_800) as i64);
        let credit_cents = 5_000 + ((next_u64() % 45_000) as i64);
        let use_forgive = (next_u64() & 1) == 0;
        let fee_cents = if (next_u64() % 3) < 1 {
            ((next_u64() % 6_000) + 500) as i64
        } else {
            0
        };
        let mut loan = ServicingLoanInput {
            id: format!("SWEEP150-{i}"),
            start_date: "2026-01-01".into(),
            snapshot_date: "2026-01-25".into(),
            principal_cents: principal,
            annual_rate_bps: rate_bps,
            term_months: 12,
            billing_model: model,
            convention: DayCountConvention::Thirty360,
            rounding_mode: RoundingMode::RoundHalfUp,
            ..Default::default()
        };
        if fee_cents > 0 {
            loan.fees.push(ServicingDatedFee {
                id: "F".into(),
                effective_date: "2026-01-10".into(),
                amount_cents: fee_cents,
                label: "Fee".into(),
                ..Default::default()
            });
        }
        loan = if use_forgive {
            forgive(loan, "2026-01-20", credit_cents)
        } else {
            credit(loan, "2026-01-20", credit_cents)
        };
        let open_cert = certify_servicing_loan(&loan).unwrap();
        assert_eq!(open_cert.status, "CERTIFIED", "open {i} {model:?}: {:?}", open_cert.invariants);
        let quote = run(loan.clone()).summary.payoff_quote_cents;

        // Paying exact quote closes with $0 owed and $0 overpayment
        let mut exact_pay = loan.clone();
        exact_pay.snapshot_date = "2026-01-26".into();
        exact_pay.deposits.push(pay("2026-01-25", quote));
        let ep_rep = run(exact_pay.clone());
        assert_eq!(ep_rep.summary.payoff_quote_cents, 0, "exact {i} {model:?}");
        assert_eq!(ep_rep.summary.unallocated_overpayment_cents, 0, "exact over {i} {model:?}");
        assert_eq!(
            certify_servicing_loan(&exact_pay).unwrap().status,
            "CERTIFIED",
            "exact cert {i} {model:?}"
        );

        // Overpaying by $100 yields exact $100.00 unallocated overpayment
        let mut over_pay = loan;
        over_pay.snapshot_date = "2026-01-26".into();
        over_pay.deposits.push(pay("2026-01-25", quote + 10_000));
        let op_rep = run(over_pay.clone());
        assert_eq!(op_rep.summary.payoff_quote_cents, 0, "over {i} {model:?}");
        assert_eq!(op_rep.summary.unallocated_overpayment_cents, 10_000, "over amt {i} {model:?}");
        assert_eq!(
            certify_servicing_loan(&over_pay).unwrap().status,
            "CERTIFIED",
            "over cert {i} {model:?}"
        );
    }
}
