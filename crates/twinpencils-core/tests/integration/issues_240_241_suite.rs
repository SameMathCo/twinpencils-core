//! Comprehensive regression & adversarial tests for GitHub issues #240 and #241
//! (including post-maturity Rule L-1 & fixed-dollar tolerance, highlights.maturedBalanceCents,
//! Appendix J (b)(5)(v)/(vi) singlePaymentBasis >= 1yr, and ASC 842 BEGINNING_OF_PERIOD residual row).

use twinpencils_core::calendar::DayCountConvention;
use twinpencils_core::commercial::{
    evaluate_lease_schedule, LeaseClassification, LeasePaymentTiming, LeaseScheduleInput,
};
use twinpencils_core::date::{days_in_month, Ymd};
use twinpencils_core::formal_proofs::certify_servicing_loan;
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{
    evaluate_servicing_loan, AllocationStrategy, BillingModel, LateFeeCalcMode,
    ServicingDeposit, ServicingLateFeeCalculation, ServicingLateFeeRule, ServicingLoanInput,
    ServicingRefund, WaterfallScope,
};
use twinpencils_core::tila::{calculate_dated_apr, DatedAprInput, DatedCashFlow, SinglePaymentBasis};

fn add_months_clamped(d: Ymd, delta: i32) -> Ymd {
    let total = d.year * 12 + d.month as i32 - 1 + delta;
    let y = total.div_euclid(12);
    let m = (total.rem_euclid(12) + 1) as u8;
    Ymd::new(y, m, d.day.min(days_in_month(y, m))).unwrap()
}

fn loan_1000(model: BillingModel, snapshot: &str) -> ServicingLoanInput {
    ServicingLoanInput {
        id: "L240".into(),
        name: "L240".into(),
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

fn fee_15() -> ServicingLateFeeRule {
    ServicingLateFeeRule {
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
    }
}

fn twelve_deps(amount_cents: i64) -> Vec<ServicingDeposit> {
    let start = Ymd::new(2027, 2, 1).unwrap();
    (0..12)
        .map(|i| ServicingDeposit {
            id: format!("d{i:02}"),
            effective_date: add_months_clamped(start, i).to_iso(),
            amount_cents,
            ..Default::default()
        })
        .collect()
}

#[test]
fn issue_240_rule_l1_post_maturity_all_5_edges_and_models() {
    // 1. AMORTIZED PER_BILL and ALL_DUE_BILLS: 12 x $79.95 (90%) -> past due after Jan 1, 2028
    //    with full unpaid shortfall in totalPastDueCents (#241 Q4), late fee ONLY on bill 12,
    //    handoff does NOT mark bill 12 satisfied, maturedBalanceCents == payoffQuoteCents.
    for scope in [None, Some(WaterfallScope::AllDueBills)] {
        let mut l = loan_1000(BillingModel::Amortized, "2028-02-01");
        l.waterfall_scope = scope;
        l.delinquency_threshold_pct_bps = Some(9_000);
        l.late_fee_rule = Some(fee_15());
        l.deposits = twelve_deps(7_995);

        let r = evaluate_servicing_loan(&l).unwrap();
        assert_eq!(r.highlights.days_past_due, 31, "scope={scope:?}");
        assert!(
            r.summary.total_past_due_cents >= 10_649,
            "full shortfall expected: {} payoff={} bills={:?}",
            r.summary.total_past_due_cents,
            r.summary.payoff_quote_cents,
            r.bills
                .iter()
                .map(|b| (b.bill_no, b.total_due_cents, b.remaining_due_cents, b.days_past_due, b.status.as_str()))
                .collect::<Vec<_>>()
        );
        assert_eq!(r.highlights.matured_balance_cents, r.summary.payoff_quote_cents);
        assert_eq!(
            r.late_fees
                .iter()
                .map(|f| (f.bill_no, f.expected_fee_cents))
                .collect::<Vec<_>>(),
            vec![(12, 1_500)],
            "scope={scope:?}"
        );
        // Earlier bills keep 0 DPD (only last bill carries post-maturity DPD).
        assert!(r.bills[..11].iter().all(|b| b.days_past_due == 0));
        assert_eq!(r.bills[11].days_past_due, 31);
        assert_eq!(certify_servicing_loan(&l).unwrap().status, "CERTIFIED");

        // On Jan 1, 2028 (exact maturity day), maturedBalanceCents MUST be 0.
        let mut l_on = l.clone();
        l_on.snapshot_date = "2028-01-01".into();
        l_on.late_fee_rule = None;
        let r_on = evaluate_servicing_loan(&l_on).unwrap();
        assert_eq!(r_on.highlights.matured_balance_cents, 0);

        // Edge: first bill 90% still stays current (no regression of #236).
        let mut l_first = l.clone();
        l_first.snapshot_date = "2027-02-20".into();
        l_first.deposits = vec![l.deposits[0].clone()];
        let r_first = evaluate_servicing_loan(&l_first).unwrap();
        assert_eq!(r_first.highlights.days_past_due, 0);
        assert!(r_first.late_fees.is_empty());

        // Edge: hand-over on Jan 20, 2028 keeps bill 12 NOT delinquencySatisfied.
        let mut l_ho = l.clone();
        l_ho.snapshot_date = "2028-01-20".into();
        l_ho.late_fee_rule = None;
        let snap = evaluate_servicing_loan(&l_ho).unwrap();
        let b12 = snap
            .closing_snapshot
            .unpaid_bills
            .iter()
            .find(|u| u.due_date == "2028-01-01")
            .unwrap();
        assert_ne!(b12.delinquency_satisfied, Some(true));
        let mut after = loan_1000(BillingModel::Amortized, "2028-02-01");
        after.waterfall_scope = scope;
        after.start_date = "2028-01-20".into();
        after.first_due_date = None;
        after.delinquency_threshold_pct_bps = Some(9_000);
        after.opening = Some(snap.closing_snapshot.clone());
        let ra = evaluate_servicing_loan(&after).unwrap();
        assert_eq!(ra.highlights.days_past_due, 31);
        assert_eq!(ra.highlights.matured_balance_cents, ra.summary.payoff_quote_cents);
        assert_eq!(certify_servicing_loan(&after).unwrap().status, "CERTIFIED");

        // Edge: refund reopening bill 12 after maturity keeps post-maturity DPD valid & certified.
        let mut l_ref = l.clone();
        l_ref.late_fee_rule = None;
        l_ref.deposits[11].refunds = vec![ServicingRefund {
            id: "rf12".into(),
            effective_date: "2028-01-15".into(),
            amount_cents: 1_000,
            ..Default::default()
        }];
        let r_ref = evaluate_servicing_loan(&l_ref).unwrap();
        assert!(r_ref.highlights.days_past_due > 0);
        assert_eq!(certify_servicing_loan(&l_ref).unwrap().status, "CERTIFIED");
    }

    // 2. DSI & MOB: 11 x $82.61 (93%) + $88.83 last -> past due on Feb 1, 2028 with 31 DPD.
    for (model, payoff) in [
        (BillingModel::DailySimpleInterest, 7_338),
        (BillingModel::MonthlyOnBalance, 7_363),
    ] {
        let mut l = loan_1000(model, "2028-02-01");
        l.delinquency_threshold_pct_bps = Some(9_000);
        let start = Ymd::new(2027, 2, 1).unwrap();
        l.deposits = (0..12)
            .map(|i| ServicingDeposit {
                id: format!("d{i:02}"),
                effective_date: add_months_clamped(start, i).to_iso(),
                amount_cents: if i < 11 { 8_261 } else { 8_883 },
                ..Default::default()
            })
            .collect();
        let r = evaluate_servicing_loan(&l).unwrap();
        assert_eq!(r.summary.payoff_quote_cents, payoff, "{model:?}");
        assert!(r.highlights.days_past_due >= 31, "{model:?}: {}", r.highlights.days_past_due);
        assert_eq!(r.highlights.matured_balance_cents, payoff);
        assert_eq!(certify_servicing_loan(&l).unwrap().status, "CERTIFIED");

        // Late fee on last bill fires once past grace!
        let mut lf = l.clone();
        lf.late_fee_rule = Some(fee_15());
        let r_lf = evaluate_servicing_loan(&lf).unwrap();
        assert!(
            r_lf.late_fees.iter().any(|f| f.bill_no == 12 && f.expected_fee_cents == 1_500),
            "{model:?}: {:?}",
            r_lf.late_fees
        );
    }
}

#[test]
fn issue_241_item_1_post_maturity_tolerance_judged_at_maturity_and_handoff() {
    let start = Ymd::new(2027, 2, 1).unwrap();
    for (pct_bps, thr_cents, last_pmt) in [
        (Some(9_000), 0, 7_995),
        (None, 500, 8_386),
    ] {
        let mut base = loan_1000(BillingModel::DailySimpleInterest, "2028-01-01");
        base.delinquency_threshold_pct_bps = pct_bps;
        base.delinquency_threshold_cents = thr_cents;
        base.deposits = (0..12)
            .map(|i| ServicingDeposit {
                id: format!("d{i:02}"),
                effective_date: add_months_clamped(start, i).to_iso(),
                amount_cents: if i < 11 { 8_883 } else { last_pmt },
                ..Default::default()
            })
            .collect();

        // Day-by-day from Jan 1 to Aug 1, 2028: stays 0 DPD (no jump when interest grows past tol),
        // and maturedBalanceCents > 0 after Jan 1 so servicers can still find the matured balance.
        let mut cur = Ymd::new(2028, 1, 1).unwrap();
        let end = Ymd::new(2028, 8, 1).unwrap();
        while cur <= end {
            base.snapshot_date = cur.to_iso();
            let r = evaluate_servicing_loan(&base).unwrap();
            assert_eq!(r.highlights.days_past_due, 0, "snap={cur} pct={pct_bps:?} thr={thr_cents}");
            if cur > Ymd::new(2028, 1, 1).unwrap() {
                assert_eq!(r.highlights.matured_balance_cents, r.summary.payoff_quote_cents);
                assert!(r.highlights.matured_balance_cents > 0);
            } else {
                assert_eq!(r.highlights.matured_balance_cents, 0);
            }
            cur = cur.add_days(1);
        }

        // Hand-over on Feb 1, 2028 preserves delinquencySatisfied on last bill so Mar 1 stays 0 DPD.
        base.snapshot_date = "2028-02-01".into();
        let snap = evaluate_servicing_loan(&base).unwrap();
        let last_ub = snap.closing_snapshot.unpaid_bills.last().unwrap();
        assert_eq!(last_ub.delinquency_satisfied, Some(true), "pct={pct_bps:?} thr={thr_cents}");
        let mut after = loan_1000(BillingModel::DailySimpleInterest, "2028-03-01");
        after.start_date = "2028-02-01".into();
        after.first_due_date = None;
        after.delinquency_threshold_pct_bps = pct_bps;
        after.delinquency_threshold_cents = thr_cents;
        after.opening = Some(snap.closing_snapshot.clone());
        let ra = evaluate_servicing_loan(&after).unwrap();
        assert_eq!(ra.highlights.days_past_due, 0, "handoff pct={pct_bps:?} thr={thr_cents}");
        assert_eq!(ra.highlights.matured_balance_cents, ra.summary.payoff_quote_cents);
    }

    // Tamper-killer: ProofCertificateV1 MUST reject a post-maturity report with daysPastDue=0
    // when remaining principal exceeds the tolerance, AND reject wrong maturedBalanceCents.
    let mut bad_loan = loan_1000(BillingModel::Amortized, "2028-02-01");
    bad_loan.delinquency_threshold_pct_bps = Some(9_000);
    bad_loan.deposits = twelve_deps(7_995);
    let mut tampered = evaluate_servicing_loan(&bad_loan).unwrap();
    tampered.highlights.days_past_due = 0;
    tampered.highlights.is_past_due = false;
    for b in &mut tampered.bills {
        b.days_past_due = 0;
        if b.status == "PAST_DUE" {
            b.status = "OPEN".into();
        }
    }
    tampered.summary.total_past_due_cents = 0;
    let cert =
        twinpencils_core::formal_proofs::verify_servicing_report_invariants(&bad_loan, &tampered)
            .unwrap();
    assert_eq!(cert.status, "INVARIANT_FAILED");
    assert_eq!(cert.invariants.len(), 7);

    let mut bad_mat = evaluate_servicing_loan(&bad_loan).unwrap();
    bad_mat.highlights.matured_balance_cents = 0;
    let cert2 =
        twinpencils_core::formal_proofs::verify_servicing_report_invariants(&bad_loan, &bad_mat)
            .unwrap();
    assert_eq!(cert2.status, "INVARIANT_FAILED");
}

#[test]
fn issue_241_items_2_and_3_single_payment_basis_and_lease_residual_row() {
    // Item 2: Appendix J (b)(5)(v)(A) — terms >= 1 year ending in whole months match WHOLE_MONTHS.
    for (pay, want) in [
        ("2028-07-15", 12.7882),
        ("2028-12-15", 9.9603),
        ("2029-10-15", 6.8388),
    ] {
        for basis in [SinglePaymentBasis::WholeMonths, SinglePaymentBasis::ActualDays] {
            let r = calculate_dated_apr(&DatedAprInput {
                advances: vec![DatedCashFlow {
                    date: "2027-01-15".into(),
                    amount_cents: 1_000_000,
                }],
                payments: vec![DatedCashFlow {
                    date: pay.into(),
                    amount_cents: 1_200_000,
                }],
                prepaid_finance_charge_cents: 0,
                unit_period: None,
                custom_period_length: None,
                single_payment_basis: Some(basis),
            })
            .unwrap();
            assert!(
                (r.annual_percentage_rate_pct - want).abs() < 0.00005,
                "{pay} {basis:?}: got {}, want {want}",
                r.annual_percentage_rate_pct
            );
        }
    }
    // Under a year keeps (b)(5)(vi) choice.
    let under_wm = calculate_dated_apr(&DatedAprInput {
        advances: vec![DatedCashFlow { date: "2027-01-15".into(), amount_cents: 1_000_000 }],
        payments: vec![DatedCashFlow { date: "2027-04-15".into(), amount_cents: 1_200_000 }],
        prepaid_finance_charge_cents: 0,
        unit_period: None,
        custom_period_length: None,
        single_payment_basis: Some(SinglePaymentBasis::WholeMonths),
    })
    .unwrap();
    let under_ad = calculate_dated_apr(&DatedAprInput {
        advances: vec![DatedCashFlow { date: "2027-01-15".into(), amount_cents: 1_000_000 }],
        payments: vec![DatedCashFlow { date: "2027-04-15".into(), amount_cents: 1_200_000 }],
        prepaid_finance_charge_cents: 0,
        unit_period: None,
        custom_period_length: None,
        single_payment_basis: Some(SinglePaymentBasis::ActualDays),
    })
    .unwrap();
    assert!((under_wm.annual_percentage_rate_pct - 80.0).abs() < 0.00005);
    assert!((under_ad.annual_percentage_rate_pct - 81.1111).abs() < 0.00005);

    // Item 3: BEGINNING_OF_PERIOD with guaranteed residual places residual on period term_months + 1
    // at start + term_months (end of lease), for FINANCE/OPERATING, r=0/r>0, n=1/n=12, mu=0/2/3.
    for cls in [LeaseClassification::Finance, LeaseClassification::Operating] {
        for disc_bps in [0i64, 600i64] {
            for term in [1u32, 12u32] {
                for mu in [0u8, 2u8, 3u8] {
                    let rep = evaluate_lease_schedule(&LeaseScheduleInput {
                        start_date: "2027-01-01".into(),
                        term_months: term,
                        monthly_lease_payment_minor_units: 100_000,
                        discount_rate_bps: disc_bps,
                        discount_rate_pct: None,
                        classification: cls,
                        payment_timing: LeasePaymentTiming::BeginningOfPeriod,
                        initial_direct_costs_minor_units: 0,
                        prepaid_lease_minor_units: 0,
                        lease_incentives_minor_units: 0,
                        guaranteed_residual_minor_units: 200_000,
                        currency_minor_units: Some(mu),
                        rounding_mode: RoundingMode::RoundHalfUp,
                    })
                    .unwrap();
                    assert_eq!(rep.periods.len(), (term + 1) as usize);
                    assert_eq!(rep.periods[(term - 1) as usize].lease_payment_minor_units, 100_000);
                    let res_row = rep.periods.last().unwrap();
                    assert_eq!(res_row.period, term + 1);
                    assert_eq!(
                        res_row.due_date,
                        add_months_clamped(Ymd::new(2027, 1, 1).unwrap(), term as i32).to_iso()
                    );
                    assert_eq!(res_row.lease_payment_minor_units, 200_000);
                    assert_eq!(res_row.closing_liability_minor_units, 0);
                    assert_eq!(res_row.closing_rou_asset_minor_units, 0);
                    let sum_pmt: i64 = rep.periods.iter().map(|r| r.lease_payment_minor_units).sum();
                    assert_eq!(sum_pmt, rep.total_lease_payments_minor_units);
                    assert_eq!(
                        rep.initial_lease_liability_minor_units
                            + rep.total_interest_expense_minor_units,
                        rep.total_lease_payments_minor_units
                    );
                    if term == 12 && disc_bps == 600 && cls == LeaseClassification::Finance {
                        assert_eq!(rep.initial_lease_liability_minor_units, 1_356_084);
                        assert_eq!(rep.periods[11].due_date, "2027-12-01");
                        assert_eq!(rep.periods[12].due_date, "2028-01-01");
                    }
                }
            }
        }
    }
}
