//! Permanent regression, sibling-model, `#355` solver-rule, ADR 0011, and
//! tamper-killer suite for Issues #345–#357 (`v0.29.0`).

use serde_json::{json, Value};
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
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
    assert_eq!(
        cert.status,
        "CERTIFIED",
        "{label}: {:?}",
        cert.invariants.iter().filter(|i| !i.passed).collect::<Vec<_>>()
    );
    rep
}

#[test]
fn issue_345_amortized_same_day_term_recalc_after_extra_principal_and_tamper_killer() {
    for (principal, rate) in [(1_000_000i64, 12.0), (600_000, 18.0)] {
        for snap in ["2026-01-25", "2026-01-31"] {
            for pct in [0i64, 20] {
                for term in [false, true] {
                    let changes = if term {
                        json!([{"id": "C", "effectiveDate": snap, "type": "TERM", "addPayments": 6, "payment": "RECALCULATE"}])
                    } else {
                        json!([])
                    };
                    let deposits = if pct > 0 {
                        json!([{"id": "A", "effectiveDate": "2026-01-20", "amountCents": principal * pct / 100, "applyTo": ["PRINCIPAL"]}])
                    } else {
                        json!([])
                    };
                    let loan = json!({
                        "id": "L345",
                        "name": "L345",
                        "startDate": "2026-01-01",
                        "snapshotDate": snap,
                        "principalCents": principal,
                        "annualRatePct": rate,
                        "termMonths": 12,
                        "billingModel": "AMORTIZED",
                        "convention": "THIRTY_360",
                        "allocationStrategy": "FIFO",
                        "roundingMode": "ROUND_HALF_UP",
                        "changes": changes,
                        "deposits": deposits,
                    });
                    let q = eval_cert(loan.clone(), &format!("#345 base {principal} {snap} {pct} {term}"))
                        .summary
                        .payoff_quote_cents;
                    let mut paid = loan.clone();
                    paid["deposits"].as_array_mut().unwrap().push(json!({
                        "id": "Z",
                        "effectiveDate": snap,
                        "amountCents": q
                    }));
                    let after = eval_cert(paid, &format!("#345 paid {principal} {snap} {pct} {term}"));
                    assert_eq!(after.summary.payoff_quote_cents, 0);
                    assert_eq!(after.summary.remaining_principal_cents, 0);
                    assert_eq!(after.summary.unallocated_overpayment_cents, 0);
                    assert!(after.highlights.is_paid_in_full);
                }
            }
        }
    }

    // Tamper-killer: understating payoffQuoteCents by 300c on a same-day TERM(RECALCULATE) fails certificate.
    let bad_loan = json!({
        "id": "L345T",
        "name": "L345T",
        "startDate": "2026-01-01",
        "snapshotDate": "2026-01-25",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": "AMORTIZED",
        "convention": "THIRTY_360",
        "allocationStrategy": "FIFO",
        "roundingMode": "ROUND_HALF_UP",
        "changes": [{"id": "C", "effectiveDate": "2026-01-25", "type": "TERM", "addPayments": 6, "payment": "RECALCULATE"}],
        "deposits": [{"id": "A", "effectiveDate": "2026-01-20", "amountCents": 200_000, "applyTo": ["PRINCIPAL"]}],
    });
    let inp = parse_input(bad_loan);
    let mut rep = evaluate_servicing_loan(&inp).unwrap();
    rep.summary.payoff_quote_cents -= 300;
    let bad_cert = verify_servicing_report_invariants(&inp, &rep).unwrap();
    assert_eq!(bad_cert.status, "INVARIANT_FAILED");
}

#[test]
fn issue_346_future_per_term_fees_amortized_split_payoffs_and_same_day_modify_frequency() {
    let d = "2026-01-20";
    for (principal, rate) in [(1_000_000i64, 12.0), (600_000, 18.0)] {
        let earned = (principal as f64 * rate * 19.0 / 36_000.0).round() as i64;
        let total = principal + earned;
        let first = total / 2;
        for kind in ["NONE", "FREQUENCY", "MODIFY"] {
            for fee in [0i64, 500] {
                let changes = match kind {
                    "FREQUENCY" => json!([{"type": "FREQUENCY", "id": "X", "effectiveDate": d, "firstDueDate": "2026-02-01", "paymentFrequency": "BI_WEEKLY"}]),
                    "MODIFY" => json!([{"type": "MODIFY", "id": "X", "effectiveDate": d, "firstDueDate": "2026-02-01", "payments": 12, "paymentCents": 80_000}]),
                    _ => json!([]),
                };
                let ptf = if fee > 0 {
                    json!([{"period": 2, "feeCents": fee, "financeCharge": true}])
                } else {
                    json!([])
                };
                let mk = |amounts: &[i64]| {
                    let deps: Vec<Value> = amounts
                        .iter()
                        .enumerate()
                        .map(|(i, &amt)| json!({"id": format!("p{i}"), "effectiveDate": d, "amountCents": amt}))
                        .collect();
                    json!({
                        "id": "L346",
                        "name": "L346",
                        "principalCents": principal,
                        "annualRatePct": rate,
                        "termMonths": 12,
                        "billingModel": "AMORTIZED",
                        "convention": "THIRTY_360",
                        "roundingMode": "ROUND_HALF_UP",
                        "startDate": "2026-01-01",
                        "snapshotDate": d,
                        "allocationStrategy": "FIFO",
                        "changes": changes,
                        "perTermFees": ptf,
                        "deposits": deps,
                    })
                };
                assert_eq!(eval_cert(mk(&[]), "#346 quote").summary.payoff_quote_cents, total);
                assert_eq!(eval_cert(mk(&[first]), "#346 half").summary.payoff_quote_cents, total - first);
                for more in [0i64, 1, 499] {
                    let lump = eval_cert(mk(&[total + more]), "#346 lump").summary;
                    let split = eval_cert(mk(&[first, total - first + more]), "#346 split").summary;
                    assert_eq!(
                        (lump.payoff_quote_cents, lump.total_paid_interest_cents, lump.unallocated_overpayment_cents),
                        (0, earned, more)
                    );
                    assert_eq!(
                        (split.payoff_quote_cents, split.total_paid_interest_cents, split.unallocated_overpayment_cents),
                        (0, earned, more)
                    );
                }
            }
        }
    }
}

#[test]
fn issue_347_dsi_no_phantom_backdated_late_fee_on_march_15_quote() {
    for (principal, rate) in [(1_000_000i64, 12.0), (600_000, 18.0)] {
        for late in [false, true] {
            for (snap, days) in [("2026-03-10", 50.0), ("2026-03-15", 55.0)] {
                let remaining = principal / 20;
                let mut loan = json!({
                    "id": "L347",
                    "name": "L347",
                    "startDate": "2026-01-01",
                    "snapshotDate": snap,
                    "principalCents": principal,
                    "annualRatePct": rate,
                    "termMonths": 12,
                    "billingModel": "DAILY_SIMPLE_INTEREST",
                    "convention": "THIRTY_360",
                    "allocationStrategy": "FIFO",
                    "roundingMode": "ROUND_HALF_UP",
                    "deposits": [{"id": "A", "effectiveDate": "2026-01-20", "amountCents": principal - remaining, "applyTo": ["PRINCIPAL"]}],
                });
                if late {
                    loan["lateFeeRule"] = json!({
                        "graceDays": 10,
                        "calculation": {"mode": "FLAT_CENTS", "flatCents": 1_500},
                        "applyToLoan": true
                    });
                }
                let interest = (principal as f64 * rate * 19.0 / 36_000.0).round() as i64
                    + (remaining as f64 * rate * days / 36_000.0).round() as i64;
                let before = eval_cert(loan.clone(), &format!("#347 before {principal} {late} {snap}"));
                assert_eq!(before.summary.accrued_interest_to_snapshot_cents, interest);
                let due = before.summary.payoff_quote_cents;
                assert_eq!(due, remaining + interest + if late { 1_500 } else { 0 });
                let mut paid_in = loan;
                paid_in["deposits"].as_array_mut().unwrap().push(json!({
                    "id": "Z",
                    "effectiveDate": snap,
                    "amountCents": due
                }));
                let after = eval_cert(paid_in, &format!("#347 after {principal} {late} {snap}"));
                assert_eq!(after.summary.payoff_quote_cents, 0);
                assert_eq!(after.summary.unallocated_overpayment_cents, 0);
                assert!(after.highlights.is_paid_in_full);
            }
        }
    }
}

#[test]
fn issue_348_resuming_closing_snapshot_after_extra_principal_rate_or_term() {
    for (principal, rate, pmt) in [(120_000i64, 12.0, 21_000i64), (246_000, 18.0, 43_000)] {
        for is_term in [false, true] {
            for extra in [0i64, 5_000] {
                let cut = if is_term { "2026-02-24" } else { "2026-02-10" };
                let model = if is_term { "DAILY_SIMPLE_INTEREST" } else { "AMORTIZED" };
                let chg = if is_term {
                    json!([{"id": "C", "effectiveDate": "2026-02-15", "payment": "RECALCULATE", "type": "TERM", "firstDueDate": "2026-04-01", "addPayments": 2}])
                } else {
                    json!([{"id": "C", "effectiveDate": "2026-02-15", "payment": "RECALCULATE", "type": "RATE", "annualRatePct": 6.0}])
                };
                let mut deps = vec![json!({"id": "A", "effectiveDate": "2026-02-01", "amountCents": pmt})];
                if extra > 0 {
                    deps.push(json!({"id": "B", "effectiveDate": if is_term { "2026-02-21" } else { "2026-02-09" }, "amountCents": extra, "applyTo": ["PRINCIPAL"]}));
                }
                let full = json!({
                    "id": "L348",
                    "name": "L348",
                    "principalCents": principal,
                    "annualRatePct": rate,
                    "contractPaymentCents": pmt,
                    "billingModel": model,
                    "convention": "THIRTY_360",
                    "allocationStrategy": "FIFO",
                    "roundingMode": "ROUND_HALF_UP",
                    "termMonths": 6,
                    "startDate": "2026-01-01",
                    "snapshotDate": "2026-03-01",
                    "deposits": deps,
                    "changes": chg,
                });
                let mut first = full.clone();
                first["snapshotDate"] = json!(cut);
                if !is_term {
                    first["changes"] = json!([]);
                }
                let opening = eval_cert(first, "#348 cut").closing_snapshot;
                let mut resumed = full.clone();
                resumed["opening"] = serde_json::to_value(&opening).unwrap();
                resumed["contractPaymentCents"] = json!(opening.regular_payment_cents);
                resumed["changes"] = if is_term { json!([]) } else { chg };
                resumed["deposits"] = json!([]);
                let rf = eval_cert(full, "#348 full");
                let rr = eval_cert(resumed, "#348 resumed");
                if is_term {
                    let bf = rf.bills.iter().find(|b| b.due_date == "2026-04-01").unwrap().total_due_cents;
                    let br = rr.bills.iter().find(|b| b.due_date == "2026-04-01").unwrap().total_due_cents;
                    assert_eq!(br, bf, "#348 term {principal} {extra}");
                } else {
                    assert_eq!(rr.summary.payoff_quote_cents, rf.summary.payoff_quote_cents, "#348 rate {principal} {extra}");
                }
            }
        }
    }
}

#[test]
fn issue_349_amortized_standalone_adhoc_refund_from_paid_off_snapshot() {
    for model in ["AMORTIZED", "DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE"] {
        let orig = json!({
            "id": "L349",
            "name": "L349",
            "startDate": "2026-01-01",
            "snapshotDate": "2026-01-20",
            "principalCents": 100_000,
            "annualRatePct": 12.0,
            "termMonths": 12,
            "billingModel": model,
            "convention": "ACTUAL_365",
            "allocationStrategy": "FIFO",
            "roundingMode": "ROUND_HALF_UP",
            "deposits": [],
        });
        let q = eval_cert(orig.clone(), &format!("#349 orig {model}")).summary.payoff_quote_cents;
        let mut paid = orig.clone();
        paid["deposits"] = json!([{"id": "Z", "effectiveDate": "2026-01-20", "amountCents": q}]);
        let cs = eval_cert(paid, &format!("#349 paid {model}")).closing_snapshot;
        let mut resumed = orig.clone();
        resumed["opening"] = serde_json::to_value(&cs).unwrap();
        resumed["deposits"] = json!([{"id": "RF", "effectiveDate": "2026-01-20", "amountCents": 5_000, "isAdhocRefund": true}]);
        let rr = eval_cert(resumed, &format!("#349 adhoc {model}"));
        assert_eq!(rr.summary.payoff_quote_cents, 5_000, "{model}");
        assert_eq!(rr.summary.remaining_principal_cents, 5_000, "{model}");
        assert!(!rr.highlights.is_paid_in_full, "{model}");
    }
}

#[test]
fn issue_350_closing_snapshot_preserves_unallocated_overpayment_and_tamper_killer() {
    for model in ["AMORTIZED", "DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE"] {
        let base = json!({
            "id": "L350",
            "name": "L350",
            "startDate": "2026-01-01",
            "snapshotDate": "2026-01-20",
            "principalCents": 100_000,
            "annualRatePct": 12.0,
            "termMonths": 12,
            "billingModel": model,
            "convention": "THIRTY_360",
            "allocationStrategy": "FIFO",
            "roundingMode": "ROUND_HALF_UP",
            "deposits": [],
        });
        let q = eval_cert(base.clone(), &format!("#350 q {model}")).summary.payoff_quote_cents;
        let mut over = base.clone();
        over["deposits"] = json!([{"id": "Z", "effectiveDate": "2026-01-20", "amountCents": q + 7_777}]);
        let cs = eval_cert(over, &format!("#350 over {model}")).closing_snapshot;
        assert_eq!(cs.unallocated_overpayment_cents, 7_777, "{model}");
        let mut resumed = base.clone();
        resumed["opening"] = serde_json::to_value(&cs).unwrap();
        resumed["snapshotDate"] = json!("2026-01-25");
        let rr = eval_cert(resumed.clone(), &format!("#350 resumed {model}"));
        assert_eq!(rr.summary.unallocated_overpayment_cents, 7_777, "{model}");
        assert_eq!(rr.closing_snapshot.unallocated_overpayment_cents, 7_777, "{model}");

        // Tamper-killer: zeroing closingSnapshot.unallocatedOverpaymentCents must fail certificate.
        let inp = parse_input(resumed);
        let mut bad = rr;
        bad.closing_snapshot.unallocated_overpayment_cents = 0;
        assert_eq!(verify_servicing_report_invariants(&inp, &bad).unwrap().status, "INVARIANT_FAILED");
    }
}

#[test]
fn issue_351_mob_split_payoff_first_receipt_refund_no_negative_paid_interest() {
    let base = json!({
        "id": "L351",
        "name": "L351",
        "startDate": "2026-01-01",
        "snapshotDate": "2026-02-01",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": "MONTHLY_ON_BALANCE",
        "convention": "THIRTY_360",
        "allocationStrategy": "FIFO",
        "roundingMode": "ROUND_HALF_UP",
        "partialMonths": {"extraPrincipal": "BY_DAYS"},
        "creditUnusedDaysOnPayoff": "SAME_DAY",
        "deposits": [
            {"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_849},
            {"id": "P2", "effectiveDate": "2026-02-10", "amountCents": 500_000, "refunds": [{"id": "R1", "effectiveDate": "2026-02-15", "amountCents": 500_000}]},
        ],
    });
    let q = {
        let mut b = base.clone();
        b["snapshotDate"] = json!("2026-02-10");
        b["deposits"][1].as_object_mut().unwrap().remove("refunds");
        eval_cert(b, "#351 mid").summary.payoff_quote_cents
    };
    let mut full = base;
    full["snapshotDate"] = json!("2026-02-15");
    full["deposits"].as_array_mut().unwrap().push(json!({"id": "P3", "effectiveDate": "2026-02-10", "amountCents": q}));
    let r = eval_cert(full, "#351 refund first");
    assert!(r.summary.total_paid_interest_cents >= 0);
}

#[test]
fn issue_352_later_forgive_not_counted_as_small_balance_writeoff_and_tamper_killer() {
    for model in ["AMORTIZED", "DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE"] {
        let base = json!({
            "id": "L352",
            "name": "L352",
            "startDate": "2026-01-01",
            "snapshotDate": "2026-01-20",
            "principalCents": 100_000,
            "annualRatePct": 12.0,
            "termMonths": 12,
            "billingModel": model,
            "convention": "THIRTY_360",
            "allocationStrategy": "FIFO",
            "roundingMode": "ROUND_HALF_UP",
            "smallBalanceCents": 100,
            "deposits": [],
        });
        let q = eval_cert(base.clone(), &format!("#352 q {model}")).summary.payoff_quote_cents;
        let mut loan = base;
        loan["snapshotDate"] = json!("2026-01-25");
        loan["deposits"] = json!([
            {"id": "P", "effectiveDate": "2026-01-20", "amountCents": q - 50, "refunds": [{"id": "R", "effectiveDate": "2026-01-22", "amountCents": 5_000}]}
        ]);
        loan["changes"] = json!([{"id": "F", "effectiveDate": "2026-01-24", "type": "FORGIVE", "principalCents": 2_000}]);
        let r = eval_cert(loan.clone(), &format!("#352 {model}"));
        assert!(r.summary.written_off_small_balance_cents <= 100, "{model}");
        assert!(r.summary.total_forgiven_cents >= 2_000, "{model}");

        // Tamper-killer: writtenOffSmallBalanceCents > smallBalanceCents must fail closed.
        let inp = parse_input(loan);
        let mut bad = r;
        bad.summary.written_off_small_balance_cents = 500;
        assert_eq!(verify_servicing_report_invariants(&inp, &bad).unwrap().status, "INVARIANT_FAILED");
    }
}

#[test]
fn issue_353_mob_pro_rata_rebate_payoff_certifies_across_all_models() {
    let date = "2026-01-20";
    for (principal, rate) in [(1_000_000i64, 12.0), (600_000, 18.0)] {
        for model in ["DAILY_SIMPLE_INTEREST", "AMORTIZED", "MONTHLY_ON_BALANCE"] {
            for method in ["NONE", "PRO_RATA_TIME"] {
                let loan = json!({
                    "id": "L353",
                    "name": "L353",
                    "startDate": "2026-01-01",
                    "snapshotDate": date,
                    "principalCents": principal,
                    "annualRatePct": rate,
                    "termMonths": 12,
                    "billingModel": model,
                    "convention": "THIRTY_360",
                    "allocationStrategy": "FIFO",
                    "roundingMode": "ROUND_HALF_UP",
                    "originationFeeCents": 10_000,
                    "originationFeeRebateMethod": method,
                    "deposits": [],
                });
                let interest = (principal as f64 * rate * 19.0 / 36_000.0).round() as i64;
                let rebate = if method == "NONE" { 0 } else { (10_000.0_f64 * 346.0 / 365.0).round() as i64 };
                let quote = principal + interest - rebate;
                assert_eq!(eval_cert(loan.clone(), "#353 before").summary.payoff_quote_cents, quote);
                let mut paid = loan;
                paid["deposits"] = json!([{"id": "Z", "effectiveDate": date, "amountCents": quote}]);
                let pr = eval_cert(paid, &format!("#353 paid {model} {method}"));
                assert_eq!(pr.summary.total_paid_principal_cents, principal - rebate);
                assert_eq!(pr.summary.total_paid_interest_cents, interest);
                assert_eq!(pr.summary.origination_fee_rebate_cents, rebate);
                assert!(pr.highlights.is_paid_in_full);
            }
        }
    }
}

#[test]
fn issue_354_revolving_closing_credit_order_invariant_across_bucket_permutations() {
    let mk_input = |reversed: bool| {
        let mut buckets = vec![
            RevolvingBucketInput {
                id: "A".into(),
                kind: RevolvingBucketKind::Purchase,
                opening_balance_cents: 50_000,
                annual_rate_bps: 2400,
                annual_rate_pct: Some(24.0),
                grace_eligible: None,
            },
            RevolvingBucketInput {
                id: "B".into(),
                kind: RevolvingBucketKind::CashAdvance,
                opening_balance_cents: 50_000,
                annual_rate_bps: 2400,
                annual_rate_pct: Some(24.0),
                grace_eligible: None,
            },
        ];
        if reversed {
            buckets.reverse();
        }
        RevolvingCycleInput {
            cycle_start_date: "2026-01-01".into(),
            cycle_end_date: "2026-01-31".into(),
            balance_method: RevolvingBalanceMethod::AverageDailyBalance,
            year_basis_days: None,
            credit_limit_cents: None,
            prior_statement_balance_cents: 100_000,
            opening_credit_balance_cents: 0,
            prior_min_payment_due_cents: 2_500,
            prior_statement_paid_in_full: false,
            min_payment_floor_cents: None,
            min_payment_pct_bps: None,
            rounding_mode: RoundingMode::RoundHalfUp,
            buckets,
            transactions: vec![RevolvingTransaction {
                date: "2026-01-15".into(),
                kind: RevolvingTxKind::Payment,
                amount_cents: 100_500,
                bucket_id: None,
            }],
        }
    };
    let fwd = evaluate_revolving_cycle(&mk_input(false)).unwrap();
    let rev = evaluate_revolving_cycle(&mk_input(true)).unwrap();
    assert_eq!(fwd.total_interest_cents, rev.total_interest_cents);
    assert_eq!(fwd.closing_total_cents, rev.closing_total_cents);
    let cert = certify_revolving_account(&RevolvingCertificationInput {
        cycle: Some(mk_input(false)),
        heloc: None,
    })
    .unwrap();
    assert_eq!(cert.status, "CERTIFIED");
}

#[test]
fn issue_355_dsi_rate_recalc_binary_search_exact_vectors() {
    for (start, snap, prin, r0, r1, pmt, want_b1, want_b2) in [
        ("2027-12-01", "2028-01-01", 200_000i64, 12.0, 4.0, None, 67_346i64, 67_344i64),
        ("2025-11-01", "2025-12-01", 324_000i64, 18.0, 0.0, Some(108_000i64), 110_396i64, 110_397i64),
    ] {
        let mut loan = json!({
            "id": "L355",
            "name": "L355",
            "principalCents": prin,
            "annualRatePct": r0,
            "termMonths": 3,
            "billingModel": "DAILY_SIMPLE_INTEREST",
            "startDate": start,
            "snapshotDate": snap,
            "convention": "ACTUAL_365",
            "allocationStrategy": "FIFO",
            "roundingMode": "ROUND_HALF_UP",
            "changes": [{"id": "R", "type": "RATE", "annualRatePct": r1, "effectiveDate": snap, "payment": "RECALCULATE"}],
        });
        if let Some(p) = pmt {
            loan["contractPaymentCents"] = json!(p);
        }
        let rep = eval_cert(loan, "#355");
        assert_eq!(rep.bills[1].total_due_cents, want_b1);
        assert_eq!(rep.bills[2].total_due_cents, want_b2);
    }
}

#[test]
fn issue_356_and_357_pro_rata_rebate_early_schedule_and_io_forgiveness() {
    for model in ["AMORTIZED", "DAILY_SIMPLE_INTEREST", "MONTHLY_ON_BALANCE"] {
        let loan = json!({
            "id": "L356",
            "name": "L356",
            "billingModel": model,
            "principalCents": 120_000,
            "annualRatePct": 0.0,
            "termMonths": 12,
            "startDate": "2026-01-01",
            "snapshotDate": "2026-01-20",
            "convention": "THIRTY_360",
            "allocationStrategy": "FIFO",
            "roundingMode": "ROUND_HALF_UP",
            "originationFeeCents": 10_000,
            "originationFeeRebateMethod": "PRO_RATA_TIME",
            "deposits": [{"id": "X", "effectiveDate": "2026-01-20", "amountCents": 20_000, "applyTo": ["PRINCIPAL"]}],
        });
        let r = eval_cert(loan.clone(), &format!("#356 {model}"));
        let payments: Vec<Value> = r.bills.iter().filter(|b| b.remaining_due_cents > 0)
            .map(|b| json!({"id": b.due_date, "effectiveDate": b.due_date, "amountCents": b.remaining_due_cents}))
            .collect();
        let last_due = payments.last().unwrap()["effectiveDate"].as_str().unwrap().to_string();
        let mut paid = loan;
        paid["snapshotDate"] = json!(last_due);
        paid["deposits"].as_array_mut().unwrap().extend(payments);
        let pr = eval_cert(paid, &format!("#356 paid {model}"));
        assert_eq!(pr.summary.payoff_quote_cents, 0, "{model}");
        assert_eq!(pr.summary.unallocated_overpayment_cents, 0, "{model}");

        let io_loan = json!({
            "id": "L357",
            "name": "L357",
            "startDate": "2026-01-01",
            "snapshotDate": "2026-01-20",
            "principalCents": 1_000_000,
            "annualRatePct": 12.0,
            "termMonths": 3,
            "billingModel": model,
            "interestOnlyPeriods": 2,
            "convention": "THIRTY_360",
            "allocationStrategy": "FIFO",
            "roundingMode": "ROUND_HALF_UP",
            "changes": [{"id": "C", "effectiveDate": "2026-01-20", "type": "FORGIVE", "interestCents": 1_000}],
        });
        let ir = eval_cert(io_loan.clone(), &format!("#357 {model}"));
        let i_deps: Vec<Value> = ir.bills.iter().filter(|b| b.remaining_due_cents > 0)
            .map(|b| json!({"id": b.due_date, "effectiveDate": b.due_date, "amountCents": b.remaining_due_cents}))
            .collect();
        let i_last = i_deps.last().unwrap()["effectiveDate"].as_str().unwrap().to_string();
        let mut i_paid = io_loan;
        i_paid["snapshotDate"] = json!(i_last);
        i_paid["deposits"] = json!(i_deps);
        let ipr = eval_cert(i_paid, &format!("#357 paid {model}"));
        assert_eq!(ipr.summary.payoff_quote_cents, 0, "{model}");
        assert_eq!(ipr.summary.unallocated_overpayment_cents, 0, "{model}");
    }

    // ADR 0011 6-amount sweep on AMORTIZED with future perTermFees & same-day extra principal + TERM(RECALCULATE).
    let base = json!({
        "id": "L345-346-SWEEP",
        "name": "SWEEP",
        "startDate": "2026-01-01",
        "snapshotDate": "2026-01-25",
        "principalCents": 1_000_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": "AMORTIZED",
        "convention": "THIRTY_360",
        "allocationStrategy": "FIFO",
        "roundingMode": "ROUND_HALF_UP",
        "perTermFees": [{"period": 2, "feeCents": 500, "financeCharge": true}],
        "changes": [{"id": "C", "effectiveDate": "2026-01-25", "type": "TERM", "addPayments": 3, "payment": "RECALCULATE"}],
        "deposits": [{"id": "A", "effectiveDate": "2026-01-20", "amountCents": 100_000, "applyTo": ["PRINCIPAL"]}],
    });
    let q = eval_cert(base.clone(), "sweep base").summary.payoff_quote_cents;
    for amt in [0i64, 1, q / 2, q - 1, q, q + 100] {
        let mut v = base.clone();
        if amt > 0 {
            v["deposits"].as_array_mut().unwrap().push(json!({"id": "S", "effectiveDate": "2026-01-25", "amountCents": amt}));
        }
        let r = eval_cert(v, &format!("sweep {amt}"));
        if amt >= q {
            assert_eq!(r.summary.payoff_quote_cents, 0);
            assert_eq!(r.summary.unallocated_overpayment_cents, amt - q);
        }
    }
    assert_eq!(certify_servicing_loan(&parse_input(base)).unwrap().status, "CERTIFIED");
}

#[test]
fn self_audit_straddling_io_forgive_and_per_term_fees_same_day_frequency() {
    // Self-audit catch 1: straddling AMORTIZED IO bill (p_start < snapshot < due_d)
    // after FORGIVE when paying past-due Bill 1 on snapshot closes with zero remainder.
    let io_loan = json!({
        "id": "AUD-IO-FORGIVE",
        "name": "Audit IO Forgive",
        "startDate": "2026-01-01",
        "snapshotDate": "2026-02-15",
        "principalCents": 600_000,
        "annualRatePct": 12.0,
        "termMonths": 4,
        "interestOnlyPeriods": 2,
        "billingModel": "AMORTIZED",
        "convention": "THIRTY_360",
        "allocationStrategy": "FIFO",
        "roundingMode": "ROUND_HALF_UP",
        "deposits": [],
        "changes": [{"id": "F", "effectiveDate": "2026-01-20", "type": "FORGIVE", "interestCents": 1_000}],
    });
    let io_rep = eval_cert(io_loan.clone(), "audit IO+FORGIVE base");
    let io_deps: Vec<Value> = io_rep
        .bills
        .iter()
        .filter(|b| b.remaining_due_cents > 0)
        .map(|b| {
            let eff = if b.due_date.as_str() < "2026-02-15" {
                "2026-02-15".to_string()
            } else {
                b.due_date.clone()
            };
            json!({"id": b.due_date, "effectiveDate": eff, "amountCents": b.remaining_due_cents})
        })
        .collect();
    let last_eff = io_deps.last().unwrap()["effectiveDate"].as_str().unwrap().to_string();
    let mut io_paid = io_loan;
    io_paid["snapshotDate"] = json!(last_eff);
    io_paid["deposits"] = json!(io_deps);
    let io_after = eval_cert(io_paid, "audit IO+FORGIVE listed");
    assert_eq!(io_after.summary.payoff_quote_cents, 0);
    assert_eq!(io_after.summary.unallocated_overpayment_cents, 0);

    // Self-audit catch 2: AMORTIZED with perTermFees (feesCountTowardDelinquency: false)
    // and same-day FREQUENCY(BI_WEEKLY) while Bill 2 is past-due on snapshot certifies.
    let freq_loan = json!({
        "id": "AUD-FREQ-PTF",
        "name": "Audit Freq PTF",
        "startDate": "2026-01-01",
        "snapshotDate": "2026-03-15",
        "principalCents": 600_000,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": "AMORTIZED",
        "convention": "THIRTY_360",
        "allocationStrategy": "FIFO",
        "roundingMode": "ROUND_HALF_UP",
        "perTermFees": [{"period": 2, "feeCents": 500, "financeCharge": true}],
        "deposits": [
            {"id": "P1", "effectiveDate": "2026-02-01", "amountCents": 53_309},
            {"id": "EX", "effectiveDate": "2026-02-10", "amountCents": 60_000, "applyTo": ["PRINCIPAL"]},
        ],
        "changes": [{"id": "FR", "type": "FREQUENCY", "effectiveDate": "2026-03-15", "paymentFrequency": "BI_WEEKLY", "firstDueDate": "2026-04-01"}],
    });
    let freq_rep = eval_cert(freq_loan.clone(), "audit freq+ptf base");
    assert!(freq_rep.summary.payoff_quote_cents > 0);
    let mut freq_paid = freq_loan;
    freq_paid["deposits"].as_array_mut().unwrap().push(json!({
        "id": "PO",
        "effectiveDate": "2026-03-15",
        "amountCents": freq_rep.summary.payoff_quote_cents
    }));
    let freq_after = eval_cert(freq_paid, "audit freq+ptf paid");
    assert_eq!(freq_after.summary.payoff_quote_cents, 0);
    assert_eq!(freq_after.summary.unallocated_overpayment_cents, 0);
}
