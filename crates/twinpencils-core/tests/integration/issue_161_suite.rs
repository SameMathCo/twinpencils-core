//! Regression, handoff, randomized sweep, and tamper-killer suite for Issue #161:
//! - Q1: Mid-period `interestAdjustmentCreditToPrincipal: true` lowers principal on the credit's
//!   `effectiveDate` across DSI and MOB (WHOLE and BY_DAYS), matching AMORTIZED handoff continuity.
//! - Q2: With `perTermFees` inside a fixed payment (`feesCountTowardDelinquency: false`),
//!   earlier bills trim fee-displaced `scheduledPrincipalCents` so `sum(scheduledPrincipalCents)`
//!   equals the loan principal (`$10,000.00`), preserving TILA and `totalDueCents`.
//! - Feature: Optional `delinquencyThresholdCents` (default `0`, off) suppresses DPD/`PAST_DUE`/
//!   `totalPastDueCents`/`lateFeeRule` on de minimis shortfalls without forgiving unpaid cents.

use serde_json::{json, Value};
use twinpencils_core::MAX_MONETARY_CENTS;
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::servicing::{
    evaluate_servicing_loan, BillingModel, DatedFeeKind, ServicingDatedFee, ServicingDeposit,
    ServicingEvaluationReport, ServicingFeeItem, ServicingLateFeeRule, ServicingLoanInput,
    WaterfallScope,
};

const MODELS: [BillingModel; 3] = [
    BillingModel::DailySimpleInterest,
    BillingModel::MonthlyOnBalance,
    BillingModel::Amortized,
];

fn assert_certified_7(input: &ServicingLoanInput, label: &str) {
    let cert = certify_servicing_loan(input).unwrap_or_else(|e| panic!("{label}: certify err: {e}"));
    assert_eq!(cert.invariants.len(), 7, "{label}: invariants.len()");
    assert_eq!(
        cert.status,
        "CERTIFIED",
        "{label}: failed invariants: {:?}",
        cert.invariants.iter().filter(|i| !i.passed).collect::<Vec<_>>()
    );
}

fn base_10k_json(model: &str, snapshot: &str) -> Value {
    json!({
        "id": "iss-161",
        "name": "iss-161",
        "startDate": "2026-01-01",
        "snapshotDate": snapshot,
        "principalCents": 1_000_000,
        "annualRateBps": 1200,
        "annualRatePct": 12.0,
        "termMonths": 12,
        "billingModel": model,
        "convention": "THIRTY_360",
        "roundingMode": "ROUND_HALF_UP",
        "allocationStrategy": "FIFO",
    })
}

fn from_json(mut v: Value, extra: Value) -> ServicingLoanInput {
    v.as_object_mut()
        .unwrap()
        .extend(extra.as_object().unwrap().clone());
    serde_json::from_value(v).unwrap()
}

fn run_handoff(model: &str, extra: Value, cut: &str, target: &str) -> (ServicingEvaluationReport, ServicingEvaluationReport) {
    let l_one = from_json(base_10k_json(model, target), extra.clone());
    let r_one = evaluate_servicing_loan(&l_one).unwrap();

    let l_cut = from_json(base_10k_json(model, cut), extra.clone());
    let r_cut = evaluate_servicing_loan(&l_cut).unwrap();

    let mut l_ho_v = base_10k_json(model, target);
    l_ho_v["opening"] = serde_json::to_value(&r_cut.closing_snapshot).unwrap();
    // Copy options (partialMonths, delinquencyThresholdCents, feesCountTowardDelinquency, etc.)
    // while keeping only post-cut events.
    if let Some(obj) = extra.as_object() {
        for (k, val) in obj {
            if k == "deposits" || k == "interestAdjustments" || k == "fees" || k == "changes" {
                let kept: Vec<Value> = val
                    .as_array()
                    .unwrap_or(&vec![])
                    .iter()
                    .filter(|ev| {
                        ev.get("effectiveDate")
                            .and_then(|d| d.as_str())
                            .is_some_and(|d| d > cut)
                    })
                    .cloned()
                    .collect();
                l_ho_v[k] = Value::Array(kept);
            } else {
                l_ho_v[k] = val.clone();
            }
        }
    }
    let l_ho: ServicingLoanInput = serde_json::from_value(l_ho_v).unwrap();
    let r_ho = evaluate_servicing_loan(&l_ho).unwrap();
    assert_certified_7(&l_one, &format!("handoff-one-{model}-{cut}->{target}"));
    assert_certified_7(&l_ho, &format!("handoff-split-{model}-{cut}->{target}"));
    (r_one, r_ho)
}

#[test]
fn issue_161_q1_mid_period_credit_lowers_principal_immediately_and_hands_off() {
    let credit = json!({
        "interestAdjustmentCreditToPrincipal": true,
        "interestAdjustments": [{
            "id": "goodwill",
            "effectiveDate": "2026-01-20",
            "amountCents": -50_000
        }]
    });

    // Exact vectors on 01-20, 01-25, 02-01
    let cases = [
        ("DAILY_SIMPLE_INTEREST", json!({}), 956_333, 956_333, 957_927, 959_840),
        ("MONTHLY_ON_BALANCE", json!({}), 950_000, 956_017, 957_600, 959_500),
        (
            "MONTHLY_ON_BALANCE",
            json!({ "partialMonths": { "periodLength": "WHOLE", "extraPrincipal": "BY_DAYS" } }),
            950_000,
            956_333,
            957_916,
            959_816,
        ),
        ("AMORTIZED", json!({}), 956_333, 956_333, 957_927, 959_840),
    ];

    for (model, opts, p_20, po_20, po_25, po_01) in cases {
        let mut ex = credit.clone();
        ex.as_object_mut()
            .unwrap()
            .extend(opts.as_object().unwrap().clone());
        let l20 = from_json(base_10k_json(model, "2026-01-20"), ex.clone());
        let r20 = evaluate_servicing_loan(&l20).unwrap();
        assert_eq!(r20.summary.remaining_principal_cents, p_20, "{model} {opts} 01-20 prin");
        assert_eq!(r20.summary.payoff_quote_cents, po_20, "{model} {opts} 01-20 payoff");
        assert_certified_7(&l20, &format!("Q1-{model}-01-20"));

        let l25 = from_json(base_10k_json(model, "2026-01-25"), ex.clone());
        let r25 = evaluate_servicing_loan(&l25).unwrap();
        assert_eq!(r25.summary.payoff_quote_cents, po_25, "{model} {opts} 01-25 payoff");
        assert_certified_7(&l25, &format!("Q1-{model}-01-25"));

        let l01 = from_json(base_10k_json(model, "2026-02-01"), ex.clone());
        let r01 = evaluate_servicing_loan(&l01).unwrap();
        assert_eq!(r01.summary.payoff_quote_cents, po_01, "{model} {opts} 02-01 payoff");
        assert_certified_7(&l01, &format!("Q1-{model}-02-01"));

        // Universal Rule #4: handoff on 01-20 matches one-piece on both 01-25 and 02-01 (0¢ drift)
        for target in ["2026-01-25", "2026-02-01"] {
            let (r_one, r_ho) = run_handoff(model, ex.clone(), "2026-01-20", target);
            assert_eq!(
                r_one.summary.payoff_quote_cents, r_ho.summary.payoff_quote_cents,
                "{model} {opts} handoff payoff drift at {target}"
            );
            assert_eq!(
                r_one.summary.remaining_principal_cents, r_ho.summary.remaining_principal_cents,
                "{model} {opts} handoff prin drift at {target}"
            );
            assert_eq!(
                r_one.summary.accrued_interest_to_snapshot_cents,
                r_ho.summary.accrued_interest_to_snapshot_cents,
                "{model} {opts} handoff int drift at {target}"
            );
        }
    }
}

#[test]
fn issue_161_q1_multiple_credits_small_credit_later_deposit_and_unpaid_fee() {
    for model in MODELS {
        let model_s = serde_json::to_value(model).unwrap();
        let model_str = model_s.as_str().unwrap();

        // Multiple mid-period credits
        let multi = json!({
            "interestAdjustmentCreditToPrincipal": true,
            "interestAdjustments": [
                { "id": "C1", "effectiveDate": "2026-01-15", "amountCents": -25_000 },
                { "id": "C2", "effectiveDate": "2026-01-25", "amountCents": -25_000 }
            ]
        });
        let (r_one, r_ho) = run_handoff(model_str, multi, "2026-01-20", "2026-02-01");
        assert_eq!(r_one.summary.payoff_quote_cents, r_ho.summary.payoff_quote_cents, "{model:?} multi handoff");

        // Small credit (< accrued interest -> spill == 0)
        let small = json!({
            "interestAdjustmentCreditToPrincipal": true,
            "interestAdjustments": [
                { "id": "CS", "effectiveDate": "2026-01-20", "amountCents": -2_000 }
            ]
        });
        let l_small = from_json(base_10k_json(model_str, "2026-02-01"), small);
        let r_small = evaluate_servicing_loan(&l_small).unwrap();
        let expected_small_prin = if model == BillingModel::MonthlyOnBalance {
            998_000
        } else {
            1_000_000
        };
        assert_eq!(r_small.summary.remaining_principal_cents, expected_small_prin, "{model:?} small credit prin");
        assert_certified_7(&l_small, &format!("Q1-small-{model:?}"));

        // Credit + later deposit
        let with_dep = json!({
            "interestAdjustmentCreditToPrincipal": true,
            "interestAdjustments": [
                { "id": "CD", "effectiveDate": "2026-01-20", "amountCents": -50_000 }
            ],
            "deposits": [
                { "id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_849 }
            ]
        });
        let l_dep = from_json(base_10k_json(model_str, "2026-02-15"), with_dep.clone());
        assert_certified_7(&l_dep, &format!("Q1-dep-{model:?}"));
        let (rd_one, rd_ho) = run_handoff(model_str, with_dep, "2026-01-20", "2026-02-15");
        assert_eq!(rd_one.summary.payoff_quote_cents, rd_ho.summary.payoff_quote_cents, "{model:?} dep handoff");

        // Credit exceeding principal + interest while an unpaid fee keeps the loan open
        let with_fee = json!({
            "interestAdjustmentCreditToPrincipal": true,
            "interestAdjustments": [
                { "id": "CBIG", "effectiveDate": "2026-01-20", "amountCents": -1_100_000 }
            ],
            "fees": [{
                "id": "F1",
                "effectiveDate": "2026-01-05",
                "kind": "OTHER",
                "amountCents": 2_500,
                "label": "Admin fee"
            }]
        });
        let l_fee = from_json(base_10k_json(model_str, "2026-02-01"), with_fee);
        let r_fee = evaluate_servicing_loan(&l_fee).unwrap();
        assert!(!r_fee.highlights.is_paid_in_full, "{model:?} unpaid fee keeps loan open");
        assert_eq!(r_fee.summary.unpaid_fees_cents, 2_500, "{model:?} fee remains owed");
        assert_eq!(r_fee.summary.remaining_principal_cents, 0, "{model:?} principal dropped to 0");
        assert_certified_7(&l_fee, &format!("Q1-fee-{model:?}"));
    }
}

#[test]
fn issue_161_q1_tamper_killers_reject_v013_late_credit_drift() {
    for (model, opts, stale_payoff) in [
        ("DAILY_SIMPLE_INTEREST", json!({}), 960_000),
        ("MONTHLY_ON_BALANCE", json!({}), 960_000),
        (
            "MONTHLY_ON_BALANCE",
            json!({ "partialMonths": { "periodLength": "WHOLE", "extraPrincipal": "BY_DAYS" } }),
            960_000,
        ),
    ] {
        let mut ex = json!({
            "interestAdjustmentCreditToPrincipal": true,
            "interestAdjustments": [{
                "id": "goodwill",
                "effectiveDate": "2026-01-20",
                "amountCents": -50_000
            }]
        });
        ex.as_object_mut()
            .unwrap()
            .extend(opts.as_object().unwrap().clone());
        let l = from_json(base_10k_json(model, "2026-02-01"), ex);
        let mut tampered = evaluate_servicing_loan(&l).unwrap();
        let diff = stale_payoff - tampered.summary.payoff_quote_cents;
        assert!(diff > 0);
        tampered.summary.payoff_quote_cents = stale_payoff;
        tampered.summary.accrued_interest_to_snapshot_cents += diff;
        let cert = verify_servicing_report_invariants(&l, &tampered).unwrap();
        assert_eq!(
            cert.status, "INVARIANT_FAILED",
            "{model} {opts} stale payoff {stale_payoff} must fail verifier"
        );
    }
}

#[test]
fn issue_161_q2_per_term_fees_inside_payment_conserves_scheduled_principal() {
    let fees_12: Vec<ServicingFeeItem> = (1..=12)
        .map(|p| ServicingFeeItem {
            period: p,
            fee_cents: 2_500,
            label: "Monthly service charge".into(),
            finance_charge: Some(true),
            kind: Some(DatedFeeKind::Other),
        })
        .collect();

    for model in MODELS {
        let mut l = ServicingLoanInput {
            id: "q2".into(),
            name: "q2".into(),
            start_date: "2026-01-01".into(),
            snapshot_date: "2026-01-01".into(),
            principal_cents: 1_000_000,
            annual_rate_bps: 1200,
            term_months: 12,
            billing_model: model,
            per_term_fees: fees_12.clone(),
            fees_count_toward_delinquency: false,
            ..Default::default()
        };
        let r0 = evaluate_servicing_loan(&l).unwrap();
        let sp_sum: i64 = r0.bills.iter().map(|b| b.scheduled_principal_cents).sum();
        assert_eq!(sp_sum, 1_000_000, "{model:?} unpaid sum(scheduledPrincipalCents)");
        assert_eq!(r0.bills[0].scheduled_interest_cents, 10_000);
        assert_eq!(r0.bills[0].scheduled_fees_cents, 2_500);
        assert_eq!(r0.bills[0].scheduled_principal_cents, 76_349);
        assert_eq!(r0.bills[0].total_due_cents, 88_849);
        let exp_b12_total = if model == BillingModel::Amortized { 118_847 } else { 120_553 };
        assert_eq!(r0.bills[11].total_due_cents, exp_b12_total, "{model:?} bill 12 totalDue");
        for b in &r0.bills[..11] {
            assert_eq!(
                b.scheduled_interest_cents + b.scheduled_fees_cents + b.scheduled_principal_cents,
                b.total_due_cents,
                "{model:?} bill {} parts sum",
                b.bill_no
            );
        }
        assert_certified_7(&l, &format!("Q2-unpaid-{model:?}"));

        // Tamper killer: inflate bills 1..=11 back to un-trimmed values (sum = 1_027_500)
        let mut tampered = r0.clone();
        for b in &mut tampered.bills[..11] {
            b.scheduled_principal_cents += 2_500;
        }
        let cert_bad = verify_servicing_report_invariants(&l, &tampered).unwrap();
        assert_eq!(
            cert_bad.status, "INVARIANT_FAILED",
            "{model:?} Q2 sum(scheduledPrincipal)=1_027_500 must fail verifier"
        );

        // Mid-loan after 1, 5, and 11 payments
        for paid in [1usize, 5, 11] {
            l.deposits = r0.bills[..paid]
                .iter()
                .enumerate()
                .map(|(i, b)| ServicingDeposit {
                    id: format!("P{}", i + 1),
                    effective_date: b.due_date.clone(),
                    amount_cents: b.total_due_cents,
                    ..Default::default()
                })
                .collect();
            l.snapshot_date = r0.bills[paid - 1].due_date.clone();
            let rp = evaluate_servicing_loan(&l).unwrap();
            let sp_paid: i64 = rp.bills.iter().map(|b| b.scheduled_principal_cents).sum();
            assert_eq!(sp_paid, 1_000_000, "{model:?} paid={paid} sum(scheduledPrincipalCents)");
            for b in &rp.bills {
                assert!(
                    b.scheduled_principal_cents >= b.paid_principal_cents,
                    "{model:?} paid={paid} bill {} schedPrin < paidPrin",
                    b.bill_no
                );
            }
            assert_certified_7(&l, &format!("Q2-paid{paid}-{model:?}"));
        }

        // feesCountTowardDelinquency: true remains clean and certified
        let mut on_top = l.clone();
        on_top.deposits.clear();
        on_top.snapshot_date = "2026-01-01".into();
        on_top.fees_count_toward_delinquency = true;
        let rot = evaluate_servicing_loan(&on_top).unwrap();
        let sp_ot: i64 = rot.bills.iter().map(|b| b.scheduled_principal_cents).sum();
        assert_eq!(sp_ot, 1_000_000, "{model:?} on_top sum(scheduledPrincipalCents)");
        assert_certified_7(&on_top, &format!("Q2-onTop-{model:?}"));

        // CUSTOM_ORDER with FEES last remains clean and certified
        let mut fees_last = l.clone();
        fees_last.deposits.clear();
        fees_last.snapshot_date = "2026-01-01".into();
        fees_last.allocation_strategy = twinpencils_core::servicing::AllocationStrategy::CustomOrder;
        fees_last.custom_waterfall = vec!["INTEREST".into(), "PRINCIPAL".into(), "FEES".into()];
        let rfl = evaluate_servicing_loan(&fees_last).unwrap();
        let sp_fl: i64 = rfl.bills.iter().map(|b| b.scheduled_principal_cents).sum();
        assert_eq!(sp_fl, 1_000_000, "{model:?} fees_last sum(scheduledPrincipalCents)");
        assert_certified_7(&fees_last, &format!("Q2-feesLast-{model:?}"));

        // perTermFees + negative interest adjustment (both credit_to_principal=true and false)
        for ctp in [false, true] {
            let mut l_adj = ServicingLoanInput {
                id: "q2-adj".into(),
                name: "q2-adj".into(),
                start_date: "2026-01-01".into(),
                snapshot_date: "2026-02-01".into(),
                principal_cents: 1_000_000,
                annual_rate_bps: 1200,
                term_months: 12,
                billing_model: model,
                per_term_fees: fees_12.clone(),
                fees_count_toward_delinquency: false,
                interest_adjustment_credit_to_principal: ctp,
                ..Default::default()
            };
            l_adj.interest_adjustments.push(twinpencils_core::servicing::ServicingInterestAdjustment {
                id: "CR".into(),
                effective_date: "2026-02-01".into(),
                entered_date: None,
                amount_cents: -50_000,
                reason: "Goodwill".into(),
            });
            assert_certified_7(&l_adj, &format!("Q2-adj-ctp{ctp}-{model:?}"));
        }
    }
}

#[test]
fn issue_161_delinquency_threshold_multi_model_all_due_late_fees_and_handoff() {
    let feb_short = json!({
        "deposits": [{
            "id": "P1",
            "effectiveDate": "2026-02-01",
            "amountCents": 88_848
        }]
    });

    for model in MODELS {
        let model_s = serde_json::to_value(model).unwrap();
        let model_str = model_s.as_str().unwrap();

        // Default threshold=0: 29 DPD on 2026-03-02
        let l0 = from_json(base_10k_json(model_str, "2026-03-02"), feb_short.clone());
        let r0 = evaluate_servicing_loan(&l0).unwrap();
        assert_eq!(r0.bills[0].remaining_due_cents, 1, "{model:?} t=0 Feb rem");
        assert_eq!(r0.bills[0].days_past_due, 29, "{model:?} t=0 Feb dpd");
        assert_eq!(r0.highlights.days_past_due, 29, "{model:?} t=0 max dpd");
        assert_eq!(r0.summary.total_past_due_cents, 88_850, "{model:?} t=0 totalPastDue");
        assert_certified_7(&l0, &format!("DT-0-{model:?}"));

        // Threshold = 1 and Threshold = 100: Feb 1¢ ignored for DPD/pastDue, Mar 1 DPD counted, payoff UNCHANGED!
        for thr in [1i64, 100] {
            let mut ex = feb_short.clone();
            ex["delinquencyThresholdCents"] = json!(thr);
            let lt = from_json(base_10k_json(model_str, "2026-03-02"), ex.clone());
            let rt = evaluate_servicing_loan(&lt).unwrap();
            assert_eq!(rt.bills[0].remaining_due_cents, 1, "{model:?} t={thr} Feb rem kept");
            assert_eq!(rt.bills[0].days_past_due, 0, "{model:?} t={thr} Feb dpd");
            assert_eq!(rt.bills[0].status, "PARTIAL", "{model:?} t={thr} Feb status");
            assert_eq!(rt.bills[1].days_past_due, 1, "{model:?} t={thr} Mar dpd");
            assert_eq!(rt.bills[1].status, "PAST_DUE", "{model:?} t={thr} Mar status");
            assert_eq!(rt.highlights.days_past_due, 1, "{model:?} t={thr} max dpd");
            assert!(rt.highlights.is_past_due, "{model:?} t={thr} isPastDue");
            assert_eq!(rt.summary.total_past_due_cents, 88_849, "{model:?} t={thr} totalPastDue");
            assert_eq!(
                rt.summary.payoff_quote_cents, r0.summary.payoff_quote_cents,
                "{model:?} t={thr} must never forgive the unpaid cent"
            );
            assert_certified_7(&lt, &format!("DT-{thr}-{model:?}"));

            // On 2026-02-15 (before March due): 0 DPD, not past due, still 1 open bill
            let l_mid = from_json(base_10k_json(model_str, "2026-02-15"), ex.clone());
            let r_mid = evaluate_servicing_loan(&l_mid).unwrap();
            assert_eq!(r_mid.highlights.days_past_due, 0, "{model:?} t={thr} mid dpd");
            assert!(!r_mid.highlights.is_past_due, "{model:?} t={thr} mid isPastDue");
            assert_eq!(r_mid.summary.total_past_due_cents, 0, "{model:?} t={thr} mid totalPastDue");
            assert_eq!(r_mid.highlights.open_bill_count, 1, "{model:?} t={thr} mid openBillCount");
            assert_certified_7(&l_mid, &format!("DT-mid-{thr}-{model:?}"));

            // Handoff continuity at 2026-02-15 -> 2026-03-02
            let (rh_one, rh_ho) = run_handoff(model_str, ex, "2026-02-15", "2026-03-02");
            assert_eq!(rh_one.highlights.days_past_due, rh_ho.highlights.days_past_due, "{model:?} t={thr} handoff dpd");
            assert_eq!(rh_one.summary.payoff_quote_cents, rh_ho.summary.payoff_quote_cents, "{model:?} t={thr} handoff payoff");
        }

        // Tamper killer: verifier rejects bill.daysPastDue > 0 when remaining <= threshold
        let mut lt = from_json(
            base_10k_json(model_str, "2026-03-02"),
            json!({ "delinquencyThresholdCents": 100, "deposits": [{ "id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_848 }] }),
        );
        let mut t1 = evaluate_servicing_loan(&lt).unwrap();
        t1.bills[0].days_past_due = 29;
        t1.highlights.days_past_due = 29;
        assert_eq!(
            verify_servicing_report_invariants(&lt, &t1).unwrap().status,
            "INVARIANT_FAILED",
            "{model:?} tampered bill[0].daysPastDue must fail"
        );
        // Tamper killer: verifier rejects highlights.daysPastDue mismatch
        let mut t2 = evaluate_servicing_loan(&lt).unwrap();
        t2.highlights.days_past_due = 29;
        assert_eq!(
            verify_servicing_report_invariants(&lt, &t2).unwrap().status,
            "INVARIANT_FAILED",
            "{model:?} tampered highlights.daysPastDue must fail"
        );
        // Tamper killer: verifier rejects non-zero totalPastDueCents when max DPD == 0
        lt.snapshot_date = "2026-02-15".into();
        let mut t3 = evaluate_servicing_loan(&lt).unwrap();
        t3.summary.total_past_due_cents = 1;
        assert_eq!(
            verify_servicing_report_invariants(&lt, &t3).unwrap().status,
            "INVARIANT_FAILED",
            "{model:?} tampered totalPastDueCents with 0 DPD must fail"
        );
    }

    // AMORTIZED + ALL_DUE_BILLS
    let mut all_due = from_json(
        base_10k_json("AMORTIZED", "2026-03-02"),
        json!({
            "waterfallScope": "ALL_DUE_BILLS",
            "delinquencyThresholdCents": 100,
            "deposits": [{ "id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_848 }]
        }),
    );
    all_due.waterfall_scope = Some(WaterfallScope::AllDueBills);
    let r_ad = evaluate_servicing_loan(&all_due).unwrap();
    assert_eq!(r_ad.highlights.days_past_due, 1);
    assert_eq!(r_ad.summary.total_past_due_cents, 88_849);
    assert_certified_7(&all_due, "DT-ALL_DUE_BILLS");

    // lateFeeRule: single-pass (1¢ short suppressed, 101¢ short charged)
    let lf_rule: ServicingLateFeeRule = serde_json::from_value(json!({
        "graceDays": 10,
        "calculation": { "mode": "FLAT_CENTS", "flatCents": 2_500 },
        "applyToLoan": false
    }))
    .unwrap();
    let mut lf_ok = from_json(
        base_10k_json("AMORTIZED", "2026-02-20"),
        json!({
            "delinquencyThresholdCents": 100,
            "deposits": [{ "id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_848 }]
        }),
    );
    lf_ok.late_fee_rule = Some(lf_rule.clone());
    assert!(evaluate_servicing_loan(&lf_ok).unwrap().late_fees.is_empty(), "1¢ <= 100¢ suppresses late fee");

    let mut lf_hit = from_json(
        base_10k_json("AMORTIZED", "2026-02-20"),
        json!({
            "delinquencyThresholdCents": 100,
            "deposits": [{ "id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_748 }]
        }),
    );
    lf_hit.late_fee_rule = Some(lf_rule.clone());
    let r_hit = evaluate_servicing_loan(&lf_hit).unwrap();
    assert_eq!(r_hit.late_fees.len(), 1, "101¢ > 100¢ triggers late fee");
    assert_eq!(r_hit.late_fees[0].expected_fee_cents, 2_500);

    // lateFeeRule general path (returned payment after grace date jumps shortfall from 1¢ to $888.49)
    let mut lf_ret = from_json(
        base_10k_json("DAILY_SIMPLE_INTEREST", "2026-02-25"),
        json!({
            "delinquencyThresholdCents": 100,
            "deposits": [{
                "id": "P1",
                "effectiveDate": "2026-02-01",
                "returnedDate": "2026-02-15",
                "amountCents": 88_848
            }]
        }),
    );
    lf_ret.late_fee_rule = Some(lf_rule);
    let r_ret = evaluate_servicing_loan(&lf_ret).unwrap();
    assert_eq!(r_ret.late_fees.len(), 1, "returned payment triggers late fee on general path");
    assert_eq!(r_ret.late_fees[0].fee_date, "2026-02-15");
    assert_eq!(r_ret.late_fees[0].expected_fee_cents, 2_500);

    // Post-maturity DSI shortfall crossing threshold (from <= 100¢ to > 100¢ via late M11 extra interest)
    let mut l_mat = from_json(base_10k_json("DAILY_SIMPLE_INTEREST", "2027-01-15"), json!({ "delinquencyThresholdCents": 100 }));
    let sched = evaluate_servicing_loan(&from_json(base_10k_json("DAILY_SIMPLE_INTEREST", "2026-01-01"), json!({}))).unwrap();
    l_mat.deposits = sched.bills[..11]
        .iter()
        .enumerate()
        .map(|(i, b)| ServicingDeposit {
            id: format!("M{}", i + 1),
            effective_date: if i == 10 { "2026-12-20".into() } else { b.due_date.clone() },
            amount_cents: b.total_due_cents,
            ..Default::default()
        })
        .collect();
    l_mat.deposits.push(ServicingDeposit {
        id: "M12".into(),
        effective_date: sched.bills[11].due_date.clone(),
        amount_cents: sched.bills[11].total_due_cents,
        ..Default::default()
    });
    let r_mat = evaluate_servicing_loan(&l_mat).unwrap();
    assert!(r_mat.summary.payoff_quote_cents > 100, "late M11 pushes post-maturity shortfall > 100¢: {}", r_mat.summary.payoff_quote_cents);
    assert!(r_mat.highlights.days_past_due > 0);
    assert_certified_7(&l_mat, "DT-post-maturity-crossing");

    // d == snapshot with a prior bill having remaining <= threshold must not double-count or fail cert
    let mut l_snap = from_json(
        base_10k_json("AMORTIZED", "2026-03-01"),
        json!({
            "delinquencyThresholdCents": 100,
            "deposits": [{ "id": "P1", "effectiveDate": "2026-02-01", "amountCents": 88_848 }]
        }),
    );
    let r_snap = evaluate_servicing_loan(&l_snap).unwrap();
    assert_eq!(r_snap.bills[0].remaining_due_cents, 1);
    assert_eq!(r_snap.highlights.days_past_due, 0);
    assert_certified_7(&l_snap, "DT-d-eq-snapshot-with-tiny-prior");
    l_snap.fees.push(ServicingDatedFee {
        id: "F1".into(),
        effective_date: "2026-02-10".into(),
        entered_date: None,
        kind: DatedFeeKind::Other,
        amount_cents: 500,
        waived_date: None,
        waive_entered_date: None,
        label: "Copy fee".into(),
        bill_due_date: None,
    });
    assert_certified_7(&l_snap, "DT-d-eq-snapshot-with-tiny-prior-and-fee");
}

#[test]
fn issue_161_delinquency_threshold_validation_fails_closed() {
    for bad in [json!(-1), json!(MAX_MONETARY_CENTS + 1), json!("100"), json!(1.5)] {
        let mut v = base_10k_json("AMORTIZED", "2026-02-01");
        v["delinquencyThresholdCents"] = bad.clone();
        let res = serde_json::from_value::<ServicingLoanInput>(v)
            .map_err(|e| e.to_string())
            .and_then(|inp| evaluate_servicing_loan(&inp));
        assert!(res.is_err(), "delinquencyThresholdCents={bad} must fail closed");
    }
}

#[test]
fn issue_161_randomized_delinquency_threshold_sweep_300_loans() {
    let mut seed = 161_2026u64;
    let mut next = |lo: u64, hi: u64| -> u64 {
        seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
        lo + ((seed >> 33) % (hi - lo + 1))
    };
    for i in 0..300usize {
        let model = MODELS[next(0, 2) as usize];
        let prin = (next(20, 200) * 10_000) as i64;
        let rate_bps = next(300, 2200) as i64;
        let term = [6u32, 12, 24][next(0, 2) as usize];
        let thr = [0i64, 1, 10, 100, 500][next(0, 4) as usize];
        let paid_bills = next(1, term.min(6) as u64) as usize;
        let snap_m = (paid_bills + next(0, 2) as usize).min(term as usize);
        let snap = format!("{}-{:02}-20", 2026 + snap_m / 12, (snap_m % 12) + 1);

        let base = ServicingLoanInput {
            id: format!("SW161-{i}"),
            name: format!("SW161-{i}"),
            start_date: "2026-01-01".into(),
            snapshot_date: "2026-01-01".into(),
            principal_cents: prin,
            annual_rate_bps: rate_bps,
            term_months: term,
            billing_model: model,
            ..Default::default()
        };
        let sched = evaluate_servicing_loan(&base).unwrap();
        let mut deposits = Vec::new();
        for (k, b) in sched.bills[..paid_bills].iter().enumerate() {
            let short = match next(0, 3) {
                0 => 0,
                1 => thr.min(b.total_due_cents - 1).max(0),
                2 => (thr + 1).min(b.total_due_cents - 1).max(0),
                _ => next(0, (b.total_due_cents / 2).max(1) as u64) as i64,
            };
            deposits.push(ServicingDeposit {
                id: format!("D{}", k + 1),
                effective_date: b.due_date.clone(),
                amount_cents: (b.total_due_cents - short).max(1),
                ..Default::default()
            });
        }
        let mut l = base;
        l.snapshot_date = snap;
        l.delinquency_threshold_cents = thr;
        l.deposits = deposits;
        l.late_fee_rule = Some(
            serde_json::from_value(json!({
                "graceDays": 10,
                "calculation": { "mode": "FLAT_CENTS", "flatCents": 1_500 },
                "applyToLoan": false
            }))
            .unwrap(),
        );
        assert_certified_7(&l, &format!("SW161-{i}-{model:?}-thr{thr}"));
    }
}
