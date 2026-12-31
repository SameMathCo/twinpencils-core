//! Deterministic seeded fuzz / property sweep across all Phase A–D lending engines
//! (zero new external dependencies, runs cleanly under debug, release, and overflow-checks=off).

use twinpencils_core::calendar::DayCountConvention;
use twinpencils_core::closed_end::{
    calculate_period_interest, calculate_precomputed_rebate, InterestCompounding,
    OddDaysPlacement, PeriodInterestInput, PrecomputedRebateInput, PrecomputedRebateMethod,
};
use twinpencils_core::commercial::{
    evaluate_credit_facility, evaluate_lease_schedule, evaluate_mca_factor_loan,
    CreditFacilityInput, FacilityEvent, FacilityTranche, LeaseClassification, LeasePaymentTiming,
    LeaseScheduleInput, McaFactorLoanInput,
};
use twinpencils_core::mortgage::{
    analyze_respa_escrow, certify_mortgage_servicing, evaluate_arm_schedule,
    evaluate_buydown_schedule, evaluate_pmi_schedule, ArmIndexObservation, ArmScheduleInput,
    BuydownScheduleInput, EscrowDisbursement, MortgageCertificationInput, PmiScheduleInput,
    PmiType, RespaEscrowInput,
};
use twinpencils_core::revolving::{
    certify_revolving_account, evaluate_heloc_schedule, evaluate_revolving_cycle, HelocDraw,
    HelocScheduleInput, RevolvingBalanceMethod, RevolvingBucketInput, RevolvingBucketKind,
    RevolvingCertificationInput, RevolvingCycleInput, RevolvingTransaction, RevolvingTxKind,
};
use twinpencils_core::rounding::RoundingMode;

struct Lcg(u64);

impl Lcg {
    fn next_u64(&mut self) -> u64 {
        self.0 = self
            .0
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407);
        self.0 >> 16
    }

    fn range_u32(&mut self, lo: u32, hi_inclusive: u32) -> u32 {
        lo + (self.next_u64() % ((hi_inclusive - lo + 1) as u64)) as u32
    }

    fn range_i64(&mut self, lo: i64, hi_inclusive: i64) -> i64 {
        lo + (self.next_u64() % ((hi_inclusive - lo + 1) as u64)) as i64
    }
}

#[test]
fn fuzz_closed_end_odd_days_compounding_and_rebates() {
    let mut rng = Lcg(0xA1B2_C3D4_E5F6_0001);
    let placements = [
        OddDaysPlacement::Unified,
        OddDaysPlacement::BeforeFullMonths,
        OddDaysPlacement::AfterFullMonths,
    ];
    let compoundings = [
        InterestCompounding::None,
        InterestCompounding::Daily,
        InterestCompounding::Monthly,
        InterestCompounding::SemiAnnual,
    ];

    for i in 0..80 {
        let principal = rng.range_i64(10_000, 50_000_000);
        let rate_bps = rng.range_i64(100, 3_600);
        let placement = placements[i % placements.len()];
        let compounding = compoundings[(i / 3) % compoundings.len()];
        let ignore_leap = (i % 2) == 0;

        let conv = match i % 5 {
            0 if ignore_leap => DayCountConvention::Actual365,
            1 if placement != OddDaysPlacement::Unified => DayCountConvention::ActualActual,
            2 if placement == OddDaysPlacement::Unified => DayCountConvention::ThirtyActual,
            3 => DayCountConvention::Actual365,
            _ => DayCountConvention::Thirty360,
        };
        let res = calculate_period_interest(&PeriodInterestInput {
            start_date: "2024-01-10".into(),
            end_date: "2024-04-01".into(),
            principal_cents: principal,
            annual_rate_bps: rate_bps,
            annual_rate_pct: None,
            convention: conv,
            odd_days_placement: placement,
            ignore_leap_day: ignore_leap,
            interest_compounding: compounding,
            rounding_mode: RoundingMode::RoundHalfUp,
            due_day: None,
        })
        .unwrap();
        assert!(res.interest_cents >= 0);

        let total_months = rng.range_u32(6, 84);
        let elapsed = rng.range_u32(1, total_months - 1);
        let total_int = rng.range_i64(10_000, 500_000);
        for method in [PrecomputedRebateMethod::Actuarial, PrecomputedRebateMethod::RuleOf78] {
            let reb = calculate_precomputed_rebate(&PrecomputedRebateInput {
                principal_cents: principal,
                total_precomputed_interest_cents: total_int,
                total_months,
                elapsed_months: elapsed,
                annual_rate_bps: rate_bps,
                annual_rate_pct: None,
                method,
                rounding_mode: RoundingMode::RoundHalfUp,
            })
            .unwrap();
            assert_eq!(reb.earned_interest_cents + reb.unearned_rebate_cents, total_int);
            if matches!(method, PrecomputedRebateMethod::RuleOf78) && total_months > 61 {
                assert!(reb
                    .warnings
                    .iter()
                    .any(|w| w == "RULE_OF_78_PROHIBITED_OVER_61_MONTHS"));
            }
        }
    }
}

#[test]
fn fuzz_mortgage_servicing_and_certifications() {
    let mut rng = Lcg(0xA1B2_C3D4_E5F6_0002);
    for i in 0..40 {
        let tax1 = rng.range_i64(50_000, 400_000);
        let tax2 = rng.range_i64(50_000, 400_000);
        let start_bal = rng.range_i64(0, 300_000);
        let cushion = (i % 3) as u32;
        let esc_in = RespaEscrowInput {
            starting_balance_cents: start_bal,
            cushion_months: Some(cushion),
            monthly_deposit_cents: None,
            start_month: None,
            shortage_spread_months: None,
            disbursements: vec![
                EscrowDisbursement { month: 6, amount_cents: tax1, label: "Tax 1".into() },
                EscrowDisbursement { month: 12, amount_cents: tax2, label: "Tax 2".into() },
            ],
            rounding_mode: RoundingMode::RoundHalfUp,
        };
        let esc = analyze_respa_escrow(&esc_in).unwrap();
        assert_eq!(esc.months.len(), 12);
        assert!(esc.shortage_cents == 0 || esc.surplus_cents == 0);

        let prop = rng.range_i64(25_000_000, 100_000_000);
        let ltv_pct = rng.range_i64(82, 97);
        let loan_amt = (prop * ltv_pct) / 100;
        let pmi_in = PmiScheduleInput {
            start_date: "2026-01-01".into(),
            original_property_value_cents: prop,
            original_loan_amount_cents: loan_amt,
            annual_rate_bps: rng.range_i64(400, 800),
            annual_rate_pct: None,
            term_months: 360,
            pmi_annual_rate_bps: rng.range_i64(30, 120),
            pmi_type: if i % 2 == 0 {
                PmiType::BorrowerPaidConventional
            } else {
                PmiType::FhaMip
            },
            fha_upfront_mip_bps: None,
            rounding_mode: RoundingMode::RoundHalfUp,
        };
        let pmi = evaluate_pmi_schedule(&pmi_in).unwrap();
        assert_eq!(pmi.periods.len(), 360);

        let arm_in = ArmScheduleInput {
            start_date: "2026-01-01".into(),
            principal_cents: rng.range_i64(10_000_000, 60_000_000),
            term_months: 360,
            initial_annual_rate_bps: rng.range_i64(350, 700),
            initial_annual_rate_pct: None,
            fixed_periods: 60,
            adjustment_interval_periods: 12,
            margin_bps: 250,
            index_rates_bps: vec![
                ArmIndexObservation { effective_period: 61, index_bps: rng.range_i64(100, 1_100) },
                ArmIndexObservation { effective_period: 85, index_bps: rng.range_i64(100, 1_100) },
            ],
            initial_cap_bps: 200,
            periodic_cap_bps: 100,
            lifetime_cap_bps: 500,
            lifetime_floor_bps: 250,
            rate_rounding_increment_pct: Some(0.125),
            payment_cap_bps: None,
            neg_amort_cap_pct: None,
            rounding_mode: RoundingMode::RoundHalfUp,
        };
        let arm = evaluate_arm_schedule(&arm_in).unwrap();
        assert_eq!(arm.periods.last().unwrap().closing_balance_cents, 0);

        let bd_in = BuydownScheduleInput {
            start_date: "2026-01-01".into(),
            principal_cents: rng.range_i64(10_000_000, 60_000_000),
            term_months: 360,
            note_annual_rate_bps: rng.range_i64(500, 900),
            note_annual_rate_pct: None,
            yearly_reductions_bps: vec![200, 100],
            rounding_mode: RoundingMode::RoundHalfUp,
        };
        let bd = evaluate_buydown_schedule(&bd_in).unwrap();
        assert_eq!(bd.ending_subsidy_balance_cents, 0);

        let cert = certify_mortgage_servicing(&MortgageCertificationInput {
            escrow: Some(esc_in),
            pmi: Some(pmi_in),
            arm: Some(arm_in),
            buydown: Some(bd_in),
        })
        .unwrap();
        assert_eq!(cert.status, "CERTIFIED");
        assert!(cert.all_invariants_proved);
    }

    // #342: exact 80%/90% LTV boundaries (cross-product check, no rounding leak).
    for (pmi_type, prop, loan_amt, check_idx, expect_active) in [
        (PmiType::BorrowerPaidConventional, 30_000_000i64, 24_000_000i64, 0usize, false),
        (PmiType::BorrowerPaidConventional, 30_000_000i64, 24_000_100i64, 0usize, true),
        (PmiType::FhaMip, 30_000_000i64, 27_000_000i64, 132usize, false),
        (PmiType::FhaMip, 30_000_000i64, 27_000_100i64, 132usize, true),
    ] {
        let pmi_in = PmiScheduleInput {
            start_date: "2026-01-01".into(),
            original_property_value_cents: prop,
            original_loan_amount_cents: loan_amt,
            annual_rate_bps: 0,
            annual_rate_pct: Some(0.0),
            term_months: 144,
            pmi_annual_rate_bps: 100,
            pmi_type,
            fha_upfront_mip_bps: None,
            rounding_mode: RoundingMode::RoundHalfUp,
        };
        let pmi = evaluate_pmi_schedule(&pmi_in).unwrap();
        assert_eq!(pmi.periods[check_idx].pmi_active, expect_active);
        let cert = certify_mortgage_servicing(&MortgageCertificationInput {
            escrow: None,
            pmi: Some(pmi_in),
            arm: None,
            buydown: None,
        })
        .unwrap();
        assert_eq!(cert.status, "CERTIFIED", "{:?}", cert.invariants);
    }
}

#[test]
fn fuzz_revolving_credit_and_heloc_certifications() {
    let mut rng = Lcg(0xA1B2_C3D4_E5F6_0003);
    let methods = [
        RevolvingBalanceMethod::AverageDailyBalance,
        RevolvingBalanceMethod::DailyBalance,
        RevolvingBalanceMethod::AdjustedBalance,
        RevolvingBalanceMethod::PreviousBalance,
    ];

    for i in 0..50 {
        let purch_bal = rng.range_i64(20_000, 500_000);
        let cash_bal = rng.range_i64(10_000, 200_000);
        let min_due = rng.range_i64(2_500, 10_000);
        let pay_amt = rng.range_i64(min_due, purch_bal + cash_bal);
        let cycle_in = RevolvingCycleInput {
            cycle_start_date: "2026-01-01".into(),
            cycle_end_date: "2026-01-30".into(),
            balance_method: methods[i % methods.len()],
            year_basis_days: Some(365),
            credit_limit_cents: Some(2_000_000),
            prior_statement_balance_cents: purch_bal + cash_bal,
            opening_credit_balance_cents: 0,
            prior_min_payment_due_cents: min_due,
            prior_statement_paid_in_full: (i % 3) == 0,
            min_payment_floor_cents: Some(2_500),
            min_payment_pct_bps: Some(200),
            rounding_mode: RoundingMode::RoundHalfUp,
            buckets: vec![
                RevolvingBucketInput {
                    id: "purch".into(),
                    kind: RevolvingBucketKind::Purchase,
                    opening_balance_cents: purch_bal,
                    annual_rate_bps: rng.range_i64(1_200, 2_200),
                    annual_rate_pct: None,
                    grace_eligible: Some(true),
                },
                RevolvingBucketInput {
                    id: "cash".into(),
                    kind: RevolvingBucketKind::CashAdvance,
                    opening_balance_cents: cash_bal,
                    annual_rate_bps: rng.range_i64(2_400, 3_200),
                    annual_rate_pct: None,
                    grace_eligible: Some(false),
                },
            ],
            transactions: vec![
                RevolvingTransaction {
                    date: "2026-01-10".into(),
                    kind: RevolvingTxKind::Payment,
                    amount_cents: pay_amt,
                    bucket_id: None,
                },
                RevolvingTransaction {
                    date: "2026-01-15".into(),
                    kind: RevolvingTxKind::Charge,
                    amount_cents: rng.range_i64(1_000, 25_000),
                    bucket_id: Some("purch".into()),
                },
            ],
        };
        let cyc = evaluate_revolving_cycle(&cycle_in).unwrap();
        assert_eq!(
            cyc.opening_total_cents
                + cyc.total_charges_cents
                + cyc.total_fees_cents
                + cyc.total_interest_cents
                - cyc.total_credits_cents
                - cyc.total_payments_cents,
            cyc.closing_total_cents
        );

        let limit = rng.range_i64(5_000_000, 25_000_000);
        let open_bal = rng.range_i64(500_000, limit / 3);
        let draw_amt = rng.range_i64(100_000, limit / 3);
        let heloc_in = HelocScheduleInput {
            start_date: "2026-01-01".into(),
            credit_limit_cents: limit,
            opening_balance_cents: open_bal,
            draw_months: rng.range_u32(6, 24),
            repayment_months: rng.range_u32(24, 120),
            annual_rate_bps: rng.range_i64(500, 1_100),
            annual_rate_pct: None,
            draw_min_pct_bps: None,
            draws: vec![HelocDraw { period: 3, amount_cents: draw_amt }],
            rate_resets: vec![],
            rounding_mode: RoundingMode::RoundHalfUp,
        };
        let heloc = evaluate_heloc_schedule(&heloc_in).unwrap();
        assert_eq!(heloc.periods.last().unwrap().closing_balance_cents, 0);

        let cert = certify_revolving_account(&RevolvingCertificationInput {
            cycle: Some(cycle_in),
            heloc: Some(heloc_in),
        })
        .unwrap();
        assert_eq!(cert.status, "CERTIFIED");
        assert!(cert.all_invariants_proved);
    }

    // #340: ADJUSTED_BALANCE credit spillover across buckets must leave zero interest and certify.
    let spill_in = RevolvingCycleInput {
        cycle_start_date: "2026-04-01".into(),
        cycle_end_date: "2026-04-30".into(),
        balance_method: RevolvingBalanceMethod::AdjustedBalance,
        year_basis_days: Some(360),
        credit_limit_cents: None,
        prior_statement_balance_cents: 0,
        opening_credit_balance_cents: 0,
        prior_min_payment_due_cents: 0,
        prior_statement_paid_in_full: false,
        min_payment_floor_cents: None,
        min_payment_pct_bps: None,
        rounding_mode: RoundingMode::RoundHalfUp,
        buckets: vec![
            RevolvingBucketInput {
                id: "low".into(),
                kind: RevolvingBucketKind::Purchase,
                opening_balance_cents: 10_000,
                annual_rate_bps: 0,
                annual_rate_pct: Some(0.0),
                grace_eligible: None,
            },
            RevolvingBucketInput {
                id: "high".into(),
                kind: RevolvingBucketKind::Purchase,
                opening_balance_cents: 90_000,
                annual_rate_bps: 2_400,
                annual_rate_pct: None,
                grace_eligible: None,
            },
        ],
        transactions: vec![RevolvingTransaction {
            date: "2026-04-01".into(),
            kind: RevolvingTxKind::Credit,
            amount_cents: 100_000,
            bucket_id: Some("low".into()),
        }],
    };
    let spill = evaluate_revolving_cycle(&spill_in).unwrap();
    assert_eq!(spill.total_interest_cents, 0);
    assert_eq!(
        certify_revolving_account(&RevolvingCertificationInput {
            cycle: Some(spill_in),
            heloc: None,
        })
        .unwrap()
        .status,
        "CERTIFIED"
    );

    // #341: payment held as credit satisfies minimum for both lateFeeTriggered and CARD Act excess.
    let held_min_in = RevolvingCycleInput {
        cycle_start_date: "2026-04-01".into(),
        cycle_end_date: "2026-04-30".into(),
        balance_method: RevolvingBalanceMethod::AverageDailyBalance,
        year_basis_days: Some(360),
        credit_limit_cents: None,
        prior_statement_balance_cents: 0,
        opening_credit_balance_cents: 0,
        prior_min_payment_due_cents: 2_500,
        prior_statement_paid_in_full: false,
        min_payment_floor_cents: None,
        min_payment_pct_bps: None,
        rounding_mode: RoundingMode::RoundHalfUp,
        buckets: vec![
            RevolvingBucketInput {
                id: "high".into(),
                kind: RevolvingBucketKind::Purchase,
                opening_balance_cents: 100_000,
                annual_rate_bps: 2_400,
                annual_rate_pct: None,
                grace_eligible: None,
            },
            RevolvingBucketInput {
                id: "low".into(),
                kind: RevolvingBucketKind::Purchase,
                opening_balance_cents: 0,
                annual_rate_bps: 0,
                annual_rate_pct: Some(0.0),
                grace_eligible: None,
            },
        ],
        transactions: vec![
            RevolvingTransaction {
                date: "2026-04-01".into(),
                kind: RevolvingTxKind::Credit,
                amount_cents: 100_000,
                bucket_id: Some("high".into()),
            },
            RevolvingTransaction {
                date: "2026-04-02".into(),
                kind: RevolvingTxKind::Payment,
                amount_cents: 2_500,
                bucket_id: None,
            },
            RevolvingTransaction {
                date: "2026-04-03".into(),
                kind: RevolvingTxKind::Charge,
                amount_cents: 100_000,
                bucket_id: Some("high".into()),
            },
            RevolvingTransaction {
                date: "2026-04-03".into(),
                kind: RevolvingTxKind::Charge,
                amount_cents: 100_000,
                bucket_id: Some("low".into()),
            },
            RevolvingTransaction {
                date: "2026-04-04".into(),
                kind: RevolvingTxKind::Payment,
                amount_cents: 20_000,
                bucket_id: None,
            },
        ],
    };
    let held_min = evaluate_revolving_cycle(&held_min_in).unwrap();
    assert_eq!(held_min.buckets[1].total_payments_cents, 0);
    assert!(!held_min.late_fee_triggered);
    assert_eq!(
        certify_revolving_account(&RevolvingCertificationInput {
            cycle: Some(held_min_in),
            heloc: None,
        })
        .unwrap()
        .status,
        "CERTIFIED"
    );
}

#[test]
fn fuzz_commercial_facilities_mca_and_asc842_leases() {
    let mut rng = Lcg(0xA1B2_C3D4_E5F6_0004);
    let minor_units = [0u8, 2, 3];

    for i in 0..50 {
        let mu = minor_units[i % minor_units.len()];
        let commit = rng.range_i64(10_000_000, 500_000_000);
        let draw1 = commit / 4;
        let draw2 = commit / 4;
        let repay = rng.range_i64(draw1 / 2, draw1 + draw2);
        let fac = evaluate_credit_facility(&CreditFacilityInput {
            start_date: "2026-01-01".into(),
            commitment_minor_units: commit,
            currency_minor_units: Some(mu),
            term_months: 12,
            annual_rate_bps: rng.range_i64(400, 1_400),
            annual_rate_pct: None,
            undrawn_fee_bps: rng.range_i64(0, 200),
            interest_reserve_minor_units: rng.range_i64(0, 5_000_000),
            convention: if i % 2 == 0 {
                DayCountConvention::Actual360
            } else {
                DayCountConvention::Thirty360
            },
            rounding_mode: RoundingMode::RoundHalfUp,
            draws: vec![
                FacilityEvent { period: 1, amount_minor_units: draw1 },
                FacilityEvent { period: 3, amount_minor_units: draw2 },
            ],
            repayments: vec![FacilityEvent { period: 8, amount_minor_units: repay }],
            tranches: vec![
                FacilityTranche {
                    id: "mezz".into(),
                    priority: 2,
                    principal_minor_units: draw2,
                    annual_rate_bps: 1_200,
                    annual_rate_pct: None,
                },
                FacilityTranche {
                    id: "senior".into(),
                    priority: 1,
                    principal_minor_units: draw1,
                    annual_rate_bps: 700,
                    annual_rate_pct: None,
                },
            ],
        })
        .unwrap();
        assert_eq!(fac.currency_minor_units, mu);
        assert_eq!(fac.total_drawn_minor_units - fac.total_repaid_minor_units, fac.ending_drawn_minor_units);
        assert_eq!(fac.total_drawn_minor_units, draw1 + draw2);
        assert_eq!(fac.ending_drawn_minor_units, draw1 + draw2 - repay);

        let adv = rng.range_i64(500_000, 50_000_000);
        let factor = rng.range_i64(1_050_000, 1_650_000);
        let orig_fee = rng.range_i64(0, adv / 20);
        let mca = evaluate_mca_factor_loan(&McaFactorLoanInput {
            start_date: "2026-01-01".into(),
            advance_amount_minor_units: adv,
            factor_rate_millionths: factor,
            payment_count: rng.range_u32(10, 180),
            payment_frequency_days: [1, 7, 14, 30][i % 4],
            origination_fee_minor_units: orig_fee,
            holdback_bps: Some(1_200),
            currency_minor_units: Some(mu),
            rounding_mode: RoundingMode::RoundHalfUp,
        })
        .unwrap();
        let sum_sched: i64 = mca.schedule.iter().map(|r| r.payment_minor_units).sum();
        assert_eq!(sum_sched, mca.payback_amount_minor_units);
        assert_eq!(mca.schedule.last().unwrap().remaining_payback_minor_units, 0);
        assert!(mca.imputed_apr_pct > 0.0);

        let term = rng.range_u32(12, 120);
        let pmt = rng.range_i64(50_000, 5_000_000);
        let disc_bps = rng.range_i64(0, 1_200);
        let res = rng.range_i64(0, pmt * 2);
        for cls in [LeaseClassification::Finance, LeaseClassification::Operating] {
            for timing in [
                LeasePaymentTiming::EndOfPeriod,
                LeasePaymentTiming::BeginningOfPeriod,
            ] {
                let lease = evaluate_lease_schedule(&LeaseScheduleInput {
                    start_date: "2026-01-01".into(),
                    term_months: term,
                    monthly_lease_payment_minor_units: pmt,
                    discount_rate_bps: disc_bps,
                    discount_rate_pct: None,
                    classification: cls,
                    payment_timing: timing,
                    initial_direct_costs_minor_units: rng.range_i64(0, 50_000),
                    prepaid_lease_minor_units: rng.range_i64(0, 50_000),
                    lease_incentives_minor_units: rng.range_i64(0, 20_000),
                    guaranteed_residual_minor_units: res,
                    currency_minor_units: Some(mu),
                    rounding_mode: RoundingMode::RoundHalfUp,
                })
                .unwrap();
                assert_eq!(lease.currency_minor_units, mu);
                assert_eq!(lease.payment_timing, timing);
                let sum_pmt: i64 = lease.periods.iter().map(|r| r.lease_payment_minor_units).sum();
                assert_eq!(sum_pmt, lease.total_lease_payments_minor_units);
                if timing == LeasePaymentTiming::BeginningOfPeriod && res > 0 {
                    assert_eq!(lease.periods.len(), (term + 1) as usize);
                    assert_eq!(lease.periods.last().unwrap().lease_payment_minor_units, res);
                    assert_eq!(lease.periods[(term - 1) as usize].lease_payment_minor_units, pmt);
                } else {
                    assert_eq!(lease.periods.len(), term as usize);
                }
                assert_eq!(lease.periods.last().unwrap().closing_liability_minor_units, 0);
                assert_eq!(lease.periods.last().unwrap().closing_rou_asset_minor_units, 0);
                assert_eq!(lease.total_rou_amortization_minor_units, lease.initial_rou_asset_minor_units);
                if matches!(cls, LeaseClassification::Operating) {
                    let sum_exp: i64 = lease.periods.iter().map(|r| r.total_lease_expense_minor_units).sum();
                    assert_eq!(sum_exp, lease.total_lease_expense_minor_units);
                }
            }
        }
    }
}
