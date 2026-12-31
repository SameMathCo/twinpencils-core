//! Regression, negative-control, and tamper-killer tests for Issues #337–#343
//! and the certificate-discovered #185 / #326 payoff fixes in v0.28.0.

use serde_json::{json, Value};
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::mortgage::{
    analyze_respa_escrow, certify_mortgage_servicing, evaluate_pmi_schedule, EscrowDisbursement,
    MortgageCertificationInput, PmiScheduleInput, PmiType, RespaEscrowInput,
};
use twinpencils_core::revolving::{
    certify_revolving_account, evaluate_revolving_cycle, RevolvingBalanceMethod,
    RevolvingBucketInput, RevolvingBucketKind, RevolvingCertificationInput, RevolvingCycleInput,
    RevolvingTransaction, RevolvingTxKind,
};
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{evaluate_servicing_loan, ServicingLoanInput};

fn parse_input(v: Value) -> ServicingLoanInput {
    serde_json::from_value(v).expect("valid ServicingLoanInput")
}

fn eval_cert(v: Value, label: &str) -> twinpencils_core::servicing::ServicingEvaluationReport {
    let inp = parse_input(v);
    let rep = evaluate_servicing_loan(&inp).unwrap_or_else(|e| panic!("{label} eval: {e}"));
    let cert = verify_servicing_report_invariants(&inp, &rep)
        .unwrap_or_else(|e| panic!("{label} verify: {e}"));
    assert_eq!(cert.invariants.len(), 7, "{label} invariant count");
    assert_eq!(cert.status, "CERTIFIED", "{label}: {:?}", cert.invariants);
    rep
}

#[test]
fn issue_337_dsi_rate_recalc_on_due_date_invariant_and_negative_control() {
    for (principal, rate, due, next) in [
        (100_000i64, 11.0, 33_333i64, 34_527i64),
        (200_000i64, 12.0, 66_666i64, 69_141i64),
    ] {
        let base = |deposits: Vec<Value>| {
            json!({
                "id": format!("L337-{principal}"),
                "name": "L337",
                "principalCents": principal,
                "annualRatePct": rate,
                "termMonths": 3,
                "startDate": "2026-01-01",
                "snapshotDate": "2026-02-01",
                "contractPaymentCents": due,
                "convention": "ACTUAL_365",
                "billingModel": "DAILY_SIMPLE_INTEREST",
                "allocationStrategy": "FIFO",
                "roundingMode": "ROUND_HALF_UP",
                "deposits": deposits,
                "changes": [{
                    "id": "r",
                    "type": "RATE",
                    "effectiveDate": "2026-02-01",
                    "annualRatePct": 18.0,
                    "payment": "RECALCULATE"
                }]
            })
        };
        for amt in [0i64, 1, (due + 1) / 2, due] {
            let deps = if amt > 0 {
                vec![json!({ "id": "P", "effectiveDate": "2026-02-01", "amountCents": amt })]
            } else {
                vec![]
            };
            let rep = eval_cert(base(deps), &format!("#337 {principal} amt={amt}"));
            let totals: Vec<i64> = rep.bills.iter().map(|b| b.total_due_cents).collect();
            assert_eq!(totals, vec![due, next, next], "#337 {principal} amt={amt}");
        }
        // Negative control: paying due plus extra principal lowers subsequent recalculated bills.
        let over_rep = eval_cert(
            base(vec![
                json!({ "id": "P", "effectiveDate": "2026-02-01", "amountCents": due }),
                json!({ "id": "XP", "effectiveDate": "2026-02-01", "amountCents": 10_000, "applyTo": ["PRINCIPAL"] }),
            ]),
            &format!("#337 {principal} over"),
        );
        assert!(
            over_rep.bills[1].total_due_cents < next,
            "Paying beyond due must lower recalculated bill: {} vs {next}",
            over_rep.bills[1].total_due_cents
        );
        // Paying quoted bills clears past due and DPD.
        let quoted = eval_cert(base(vec![]), "#337 quoted");
        let deps_q: Vec<Value> = quoted.bills[..2]
            .iter()
            .map(|b| json!({ "id": b.due_date, "effectiveDate": b.due_date, "amountCents": b.total_due_cents }))
            .collect();
        let after = eval_cert(
            json!({
                "id": format!("L337-AFTER-{principal}"),
                "name": "L337",
                "principalCents": principal,
                "annualRatePct": rate,
                "termMonths": 3,
                "startDate": "2026-01-01",
                "snapshotDate": "2026-03-02",
                "contractPaymentCents": due,
                "convention": "ACTUAL_365",
                "billingModel": "DAILY_SIMPLE_INTEREST",
                "allocationStrategy": "FIFO",
                "roundingMode": "ROUND_HALF_UP",
                "deposits": deps_q,
                "changes": [{
                    "id": "r",
                    "type": "RATE",
                    "effectiveDate": "2026-02-01",
                    "annualRatePct": 18.0,
                    "payment": "RECALCULATE"
                }]
            }),
            "#337 after quoted",
        );
        assert_eq!(after.summary.total_past_due_cents, 0);
        assert_eq!(after.highlights.days_past_due, 0);
    }
}

#[test]
fn issue_338_small_balance_writeoff_stays_closed_and_tamper_killer() {
    for model in ["DAILY_SIMPLE_INTEREST", "AMORTIZED", "MONTHLY_ON_BALANCE"] {
        for (principal, rate, due, cap, gap, later) in [
            (120_000i64, 12.0, 121_200i64, 500i64, 500i64, 1i64),
            (360_000i64, 24.0, 367_200i64, 600i64, 599i64, 2i64),
            (120_000i64, 12.0, 121_200i64, 500i64, 500i64, 100i64),
        ] {
            let mk = |snapshot: &str, deposits: Vec<Value>| {
                json!({
                    "id": format!("L338-{model}-{principal}-{later}"),
                    "name": "L338",
                    "billingModel": model,
                    "principalCents": principal,
                    "annualRatePct": rate,
                    "contractPaymentCents": due,
                    "smallBalanceCents": cap,
                    "termMonths": 1,
                    "allocationStrategy": "FIFO",
                    "convention": "THIRTY_360",
                    "roundingMode": "ROUND_HALF_UP",
                    "startDate": "2026-01-01",
                    "snapshotDate": snapshot,
                    "deposits": deposits
                })
            };
            let p = json!({ "id": "P", "effectiveDate": "2026-02-01", "amountCents": due - gap });
            let q = json!({ "id": "Q", "effectiveDate": "2026-03-01", "amountCents": later });
            let first = eval_cert(mk("2026-02-01", vec![p.clone()]), &format!("#338 {model} first"));
            assert_eq!(first.summary.written_off_small_balance_cents, gap);
            assert!(first.highlights.is_paid_in_full);

            let full = eval_cert(
                mk("2026-03-01", vec![p.clone(), q.clone()]),
                &format!("#338 {model} full"),
            );
            assert_eq!(full.summary.payoff_quote_cents, 0);
            assert_eq!(full.highlights.days_past_due, 0);
            assert_eq!(full.summary.unallocated_overpayment_cents, later);
            assert_eq!(full.summary.written_off_small_balance_cents, gap);

            // Handoff preserves closed state on extra receipt.
            let ho = eval_cert(
                json!({
                    "id": format!("L338-HO-{model}-{principal}-{later}"),
                    "name": "L338",
                    "billingModel": model,
                    "principalCents": principal,
                    "annualRatePct": rate,
                    "contractPaymentCents": first.closing_snapshot.regular_payment_cents,
                    "smallBalanceCents": cap,
                    "termMonths": 1,
                    "allocationStrategy": "FIFO",
                    "convention": "THIRTY_360",
                    "roundingMode": "ROUND_HALF_UP",
                    "startDate": "2026-01-01",
                    "snapshotDate": "2026-03-01",
                    "opening": first.closing_snapshot,
                    "deposits": [q]
                }),
                &format!("#338 {model} ho"),
            );
            assert_eq!(ho.summary.payoff_quote_cents, 0);
            assert_eq!(ho.highlights.days_past_due, 0);
            assert_eq!(ho.summary.unallocated_overpayment_cents, later);

            // Negative control: a later cash refund DOES reopen a written-off loan.
            let mut rf_p = p.clone();
            rf_p["refunds"] = json!([{ "id": "R", "effectiveDate": "2026-02-15", "amountCents": 10_000 }]);
            let reopened = eval_cert(
                mk("2026-02-15", vec![rf_p]),
                &format!("#338 {model} reopened"),
            );
            assert!(!reopened.highlights.is_paid_in_full);
            assert_eq!(reopened.summary.written_off_small_balance_cents, gap);
            assert_eq!(reopened.summary.payoff_quote_cents, 10_000);

            // lateFeeRule + smallBalanceCents: closed loan gets no late fee (with or without extra receipt).
            for (lbl, deps) in [("plain", vec![p.clone()]), ("extra", vec![p.clone(), json!({ "id": "Q", "effectiveDate": "2026-03-01", "amountCents": later })])] {
                let mut lf_in = mk("2026-03-01", deps);
                lf_in["lateFeeRule"] = json!({
                    "graceDays": 10,
                    "calculation": { "mode": "FLAT_CENTS", "flatCents": 1_500 }
                });
                let lf_rep = eval_cert(lf_in, &format!("#338 {model} lateFee {lbl}"));
                assert!(lf_rep.highlights.is_paid_in_full);
                assert_eq!(lf_rep.summary.payoff_quote_cents, 0);
                assert_eq!(lf_rep.summary.written_off_small_balance_cents, gap);
                assert!(lf_rep.late_fees.is_empty(), "closed loan must not receive late fee: {:?}", lf_rep.late_fees);
            }
        }
    }

    // Tamper-killer: an open post-maturity loan that qualified for smallBalanceCents without
    // a subsequent balance-increasing event must fail certification.
    let inp_sb = parse_input(json!({
        "id": "L338-TK",
        "name": "L338-TK",
        "billingModel": "DAILY_SIMPLE_INTEREST",
        "principalCents": 120_000,
        "annualRatePct": 12.0,
        "contractPaymentCents": 121_200,
        "smallBalanceCents": 500,
        "termMonths": 1,
        "allocationStrategy": "FIFO",
        "convention": "THIRTY_360",
        "roundingMode": "ROUND_HALF_UP",
        "startDate": "2026-01-01",
        "snapshotDate": "2026-03-01",
        "deposits": [{ "id": "P", "effectiveDate": "2026-02-01", "amountCents": 120_700 }]
    }));
    let mut no_sb_inp = inp_sb.clone();
    no_sb_inp.small_balance_cents = 0;
    let fake_open_report = evaluate_servicing_loan(&no_sb_inp).unwrap();
    let tk_cert = verify_servicing_report_invariants(&inp_sb, &fake_open_report).unwrap();
    assert_eq!(tk_cert.status, "INVARIANT_FAILED", "must reject un-written-off small balance");
}

#[test]
fn issue_339_and_326_split_payoff_cash_refund_and_post_feb1_bills() {
    for (principal, rate, refund) in [(1_000_000i64, 12.0, 200_000i64), (600_000i64, 18.0, 100_000i64)] {
        let interest = ((principal as f64) * rate * 19.0 / 36_000.0).round() as i64;
        let total = principal + interest;
        let half = total / 2;
        for credit_mode in [json!("SAME_DAY"), json!(true)] {
            for snap in ["2026-01-25", "2026-02-05"] {
                let split_in = json!({
                    "id": format!("L339-{principal}-{snap}"),
                    "name": "L339",
                    "startDate": "2026-01-01",
                    "snapshotDate": snap,
                    "principalCents": principal,
                    "annualRatePct": rate,
                    "termMonths": 12,
                    "billingModel": "MONTHLY_ON_BALANCE",
                    "convention": "THIRTY_360",
                    "allocationStrategy": "FIFO",
                    "roundingMode": "ROUND_HALF_UP",
                    "partialMonths": { "extraPrincipal": "BY_DAYS" },
                    "creditUnusedDaysOnPayoff": credit_mode,
                    "deposits": [
                        { "id": "P0", "effectiveDate": "2026-01-20", "amountCents": half },
                        {
                            "id": "P1",
                            "effectiveDate": "2026-01-20",
                            "amountCents": total - half,
                            "refunds": [{ "id": "R", "effectiveDate": "2026-01-25", "amountCents": refund }]
                        }
                    ]
                });
                let rep = eval_cert(split_in.clone(), &format!("#339 {principal} {snap} {credit_mode}"));
                assert_eq!(rep.summary.total_paid_interest_cents, interest);
                assert_eq!(rep.summary.remaining_principal_cents, refund);
                if snap == "2026-01-25" {
                    assert_eq!(rep.summary.accrued_interest_to_snapshot_cents, 0);
                    assert_eq!(rep.summary.payoff_quote_cents, refund);
                    // Matches single payoff payment.
                    let mut single_in = split_in.clone();
                    single_in["deposits"] = json!([{
                        "id": "P0",
                        "effectiveDate": "2026-01-20",
                        "amountCents": total,
                        "refunds": [{ "id": "R", "effectiveDate": "2026-01-25", "amountCents": refund }]
                    }]);
                    let single_rep = eval_cert(single_in, &format!("#339 single {principal}"));
                    assert_eq!(rep.summary.payoff_quote_cents, single_rep.summary.payoff_quote_cents);
                } else if principal == 1_000_000 && rate == 12.0 {
                    // 2026-01-25..2026-02-01 (6d in 30/360) = 400c + 2026-02-01..2026-02-05 (4d) = 267c = 667c.
                    assert_eq!(rep.summary.accrued_interest_to_snapshot_cents, 667);
                    assert_eq!(rep.summary.payoff_quote_cents, refund + 667);
                }
            }
        }
    }

    // Tamper-killer: double-deducted unused_interest_credit_cents (196_333 vs 200_000) must fail cert.
    let tk_in = parse_input(json!({
        "id": "L339-TK",
        "name": "L339-TK",
        "startDate": "2026-01-01",
        "snapshotDate": "2026-01-25",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": "MONTHLY_ON_BALANCE",
        "convention": "THIRTY_360",
        "allocationStrategy": "FIFO",
        "roundingMode": "ROUND_HALF_UP",
        "partialMonths": { "extraPrincipal": "BY_DAYS" },
        "creditUnusedDaysOnPayoff": "SAME_DAY",
        "deposits": [
            { "id": "P0", "effectiveDate": "2026-01-20", "amountCents": 503_166 },
            {
                "id": "P1",
                "effectiveDate": "2026-01-20",
                "amountCents": 503_167,
                "refunds": [{ "id": "R", "effectiveDate": "2026-01-25", "amountCents": 200_000 }]
            }
        ]
    }));
    let mut bad = evaluate_servicing_loan(&tk_in).unwrap();
    bad.summary.payoff_quote_cents = 196_333;
    let cert_bad = verify_servicing_report_invariants(&tk_in, &bad).unwrap();
    assert_eq!(cert_bad.status, "INVARIANT_FAILED", "must reject discounted payoff quote");
}

#[test]
fn issue_340_adjusted_balance_credit_spillover() {
    let mk = |low: i64, high: i64, rate: f64, txs: Vec<RevolvingTransaction>| RevolvingCycleInput {
        cycle_start_date: "2026-04-01".into(),
        cycle_end_date: "2026-04-30".into(),
        year_basis_days: Some(360),
        balance_method: RevolvingBalanceMethod::AdjustedBalance,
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
                opening_balance_cents: low,
                annual_rate_bps: 0,
                annual_rate_pct: Some(0.0),
                grace_eligible: None,
            },
            RevolvingBucketInput {
                id: "high".into(),
                kind: RevolvingBucketKind::Purchase,
                opening_balance_cents: high,
                annual_rate_bps: 0,
                annual_rate_pct: Some(rate),
                grace_eligible: None,
            },
        ],
        transactions: txs,
    };
    let full_spill = mk(
        10_000,
        90_000,
        24.0,
        vec![RevolvingTransaction {
            date: "2026-04-01".into(),
            kind: RevolvingTxKind::Credit,
            bucket_id: Some("low".into()),
            amount_cents: 100_000,
        }],
    );
    let r = evaluate_revolving_cycle(&full_spill).unwrap();
    assert_eq!((r.total_interest_cents, r.closing_total_cents, r.credit_balance_cents), (0, 0, 0));
    let c = certify_revolving_account(&RevolvingCertificationInput {
        cycle: Some(full_spill),
        heloc: None,
    })
    .unwrap();
    assert_eq!(c.status, "CERTIFIED", "{:?}", c.invariants);

    let partial_spill = mk(
        20_000,
        50_000,
        12.0,
        vec![RevolvingTransaction {
            date: "2026-04-01".into(),
            kind: RevolvingTxKind::Credit,
            bucket_id: Some("low".into()),
            amount_cents: 30_000,
        }],
    );
    let rp = evaluate_revolving_cycle(&partial_spill).unwrap();
    assert_eq!((rp.total_interest_cents, rp.closing_total_cents), (400, 40_400));
    assert_eq!(
        certify_revolving_account(&RevolvingCertificationInput {
            cycle: Some(partial_spill),
            heloc: None,
        })
        .unwrap()
        .status,
        "CERTIFIED"
    );

    // Negative control: credit that does not spill keeps full 1800c interest on high bucket.
    let no_spill = mk(
        10_000,
        90_000,
        24.0,
        vec![RevolvingTransaction {
            date: "2026-04-01".into(),
            kind: RevolvingTxKind::Credit,
            bucket_id: Some("low".into()),
            amount_cents: 10_000,
        }],
    );
    let rn = evaluate_revolving_cycle(&no_spill).unwrap();
    assert_eq!((rn.total_interest_cents, rn.closing_total_cents), (1_800, 91_800));
}

#[test]
fn issue_341_card_minimum_held_as_credit_card_act() {
    let run = |min: i64, first: i64, returned: i64, amount: i64, rate: f64, second: i64| {
        let cycle = RevolvingCycleInput {
            cycle_start_date: "2026-04-01".into(),
            cycle_end_date: "2026-04-30".into(),
            year_basis_days: Some(360),
            balance_method: RevolvingBalanceMethod::AverageDailyBalance,
            credit_limit_cents: None,
            prior_statement_balance_cents: 0,
            opening_credit_balance_cents: 0,
            prior_min_payment_due_cents: min,
            prior_statement_paid_in_full: false,
            min_payment_floor_cents: None,
            min_payment_pct_bps: None,
            rounding_mode: RoundingMode::RoundHalfUp,
            buckets: vec![
                RevolvingBucketInput {
                    id: "high".into(),
                    kind: RevolvingBucketKind::Purchase,
                    opening_balance_cents: amount,
                    annual_rate_bps: 0,
                    annual_rate_pct: Some(rate),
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
                    bucket_id: Some("high".into()),
                    amount_cents: returned,
                },
                RevolvingTransaction {
                    date: "2026-04-02".into(),
                    kind: RevolvingTxKind::Payment,
                    bucket_id: None,
                    amount_cents: first,
                },
                RevolvingTransaction {
                    date: "2026-04-03".into(),
                    kind: RevolvingTxKind::Charge,
                    bucket_id: Some("high".into()),
                    amount_cents: amount,
                },
                RevolvingTransaction {
                    date: "2026-04-03".into(),
                    kind: RevolvingTxKind::Charge,
                    bucket_id: Some("low".into()),
                    amount_cents: amount,
                },
                RevolvingTransaction {
                    date: "2026-04-04".into(),
                    kind: RevolvingTxKind::Payment,
                    bucket_id: None,
                    amount_cents: second,
                },
            ],
        };
        let r = evaluate_revolving_cycle(&cycle).unwrap();
        let c = certify_revolving_account(&RevolvingCertificationInput {
            cycle: Some(cycle),
            heloc: None,
        })
        .unwrap();
        assert_eq!(c.status, "CERTIFIED", "{:?}", c.invariants);
        (
            r.buckets[1].total_payments_cents,
            r.total_interest_cents,
            r.closing_total_cents,
            r.late_fee_triggered,
        )
    };
    assert_eq!(run(2_500, 2_500, 100_000, 100_000, 24.0, 20_000), (0, 1_460, 178_960, false));
    assert_eq!(run(3_000, 5_000, 49_000, 50_000, 12.0, 10_000), (0, 340, 86_340, false));
    // Controls
    assert_eq!(run(0, 2_500, 100_000, 100_000, 24.0, 20_000), (0, 1_460, 178_960, false));
    assert_eq!(run(2_500, 2_500, 97_500, 100_000, 24.0, 20_000), (0, 1_508, 181_508, false));
}

#[test]
fn issue_342_and_343_exact_pmi_ltv_boundaries_and_respa_escrow_trough() {
    for (pmi_type, term_months, threshold, period, expected) in [
        (PmiType::FhaMip, 144u32, 9_000_000i64, 133usize, [406i64, 813i64]),
        (PmiType::BorrowerPaidConventional, 120u32, 8_000_000i64, 1usize, [8_000i64, 16_000i64]),
    ] {
        for (si, scale) in [1i64, 2i64].into_iter().enumerate() {
            let mk = |extra: i64| PmiScheduleInput {
                start_date: "2026-01-01".into(),
                original_property_value_cents: 10_000_000 * scale,
                original_loan_amount_cents: (threshold + extra * (term_months as i64)) * scale,
                annual_rate_bps: 0,
                annual_rate_pct: Some(0.0),
                term_months,
                pmi_type,
                pmi_annual_rate_bps: 120,
                fha_upfront_mip_bps: None,
                rounding_mode: RoundingMode::RoundHalfUp,
            };
            let below = evaluate_pmi_schedule(&mk(-1)).unwrap();
            let exact = evaluate_pmi_schedule(&mk(0)).unwrap();
            let above_1 = evaluate_pmi_schedule(&mk(1)).unwrap();
            let above_5 = evaluate_pmi_schedule(&mk(5)).unwrap();
            assert!(!below.periods[period - 1].pmi_active);
            assert!(!exact.periods[period - 1].pmi_active);
            assert!(above_1.periods[period - 1].pmi_active);
            assert_eq!(above_1.periods[period - 1].monthly_pmi_cents, expected[si]);
            assert!(above_5.periods[period - 1].pmi_active);
            for inp in [mk(-1), mk(0), mk(1), mk(5)] {
                let c = certify_mortgage_servicing(&MortgageCertificationInput {
                    escrow: None,
                    pmi: Some(inp),
                    arm: None,
                    buydown: None,
                })
                .unwrap();
                assert_eq!(c.status, "CERTIFIED", "{:?}", c.invariants);
            }
        }
    }

    // #343: positive-all-12-months escrow trough equals min(endingBalanceCents), not 0.
    for amount in [10_000i64, 20_000i64] {
        for start in [-5_000i64, 0i64, 5_000i64] {
            let esc_in = RespaEscrowInput {
                starting_balance_cents: start,
                monthly_deposit_cents: None,
                cushion_months: None,
                start_month: None,
                disbursements: (1..=12)
                    .map(|month| EscrowDisbursement { month, amount_cents: amount, label: String::new() })
                    .collect(),
                shortage_spread_months: None,
                rounding_mode: RoundingMode::RoundHalfUp,
            };
            let esc = analyze_respa_escrow(&esc_in).unwrap();
            let min_end = esc.months.iter().map(|m| m.ending_balance_cents).min().unwrap();
            assert_eq!(esc.deficiency_cents, (-start).max(0));
            assert_eq!(esc.lowest_projected_balance_cents, min_end);
            let c = certify_mortgage_servicing(&MortgageCertificationInput {
                escrow: Some(esc_in),
                pmi: None,
                arm: None,
                buydown: None,
            })
            .unwrap();
            assert_eq!(c.status, "CERTIFIED", "{:?}", c.invariants);
        }
    }
}

#[test]
fn bonus_issue_185_same_day_modify_frequency_near_payoff_with_per_term_fees() {
    for chg in [
        json!([{"id": "C", "effectiveDate": "2026-03-10", "type": "MODIFY", "firstDueDate": "2026-04-01", "paymentCents": 80_000, "payments": 12}]),
        json!([{"id": "C", "effectiveDate": "2026-03-10", "type": "FREQUENCY", "paymentFrequency": "BI_WEEKLY", "firstDueDate": "2026-04-01"}]),
    ] {
        let base_in = json!({
            "id": "L185-PO",
            "name": "L185-PO",
            "startDate": "2026-01-01",
            "snapshotDate": "2026-03-10",
            "principalCents": 1_000_000,
            "annualRatePct": 12.0,
            "termMonths": 12,
            "billingModel": "AMORTIZED",
            "convention": "THIRTY_360",
            "allocationStrategy": "FIFO",
            "roundingMode": "ROUND_HALF_UP",
            "perTermFees": [
                {"period": 2, "feeCents": 500},
                {"period": 3, "feeCents": 500},
                {"period": 4, "feeCents": 500}
            ],
            "changes": chg,
            "deposits": [
                {"id": "F", "effectiveDate": "2026-02-01", "amountCents": 88_849},
                {"id": "M", "effectiveDate": "2026-03-01", "amountCents": 89_349}
            ]
        });
        let q = eval_cert(base_in.clone(), "#185 base").summary.payoff_quote_cents;
        let mut paid_in = base_in;
        paid_in["deposits"].as_array_mut().unwrap().push(json!({
            "id": "PO",
            "effectiveDate": "2026-03-10",
            "amountCents": q
        }));
        let after = eval_cert(paid_in, "#185 paid payoff");
        assert_eq!(after.summary.payoff_quote_cents, 0);
        assert!(after.highlights.is_paid_in_full);
        assert_eq!(after.summary.remaining_principal_cents, 0);
    }

    // Confirm certify_servicing_loan matches directly too.
    let c = certify_servicing_loan(&parse_input(json!({
        "id": "L185-CERT",
        "name": "L185-CERT",
        "startDate": "2026-01-01",
        "snapshotDate": "2026-03-10",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": "AMORTIZED",
        "convention": "THIRTY_360",
        "allocationStrategy": "FIFO",
        "roundingMode": "ROUND_HALF_UP",
        "perTermFees": [
            {"period": 2, "feeCents": 500},
            {"period": 3, "feeCents": 500},
            {"period": 4, "feeCents": 500}
        ],
        "changes": [{"id": "C", "effectiveDate": "2026-03-10", "type": "MODIFY", "firstDueDate": "2026-04-01", "paymentCents": 80_000, "payments": 12}],
        "deposits": [
            {"id": "F", "effectiveDate": "2026-02-01", "amountCents": 88_849},
            {"id": "M", "effectiveDate": "2026-03-01", "amountCents": 89_349}
        ]
    })))
    .unwrap();
    assert_eq!(c.status, "CERTIFIED", "{:?}", c.invariants);
}
