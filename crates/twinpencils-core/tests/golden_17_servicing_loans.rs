//! Golden 17-Loan Servicing Conformance Suite (GitHub Issue #39).
//!
//! Verifies ALL 17 independent exact-fraction scenarios (A1–A13 daily simple interest,
//! B1–B4 monthly ICMA interest) across every payment split and every report date to the
//! exact cent, PLUS runtime ProofCertificate self-consistency on every scenario & snapshot.

use serde_json::Value;
use std::collections::HashMap;
use twinpencils_core::calendar::DayCountConvention;
use twinpencils_core::date::Ymd;
use twinpencils_core::formal_proofs::certify_servicing_loan;
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{
    evaluate_servicing_loan, AllocationStrategy, BillingModel, DatedFeeKind, PaymentFrequency,
    RateChangePaymentRule, ServicingChange, ServicingDatedFee, ServicingDeposit,
    ServicingDueDateOverride, ServicingLoanInput, ServicingOpeningState, ServicingRefund,
    SkipInterestRule, WaterfallScope,
};

#[test]
fn golden_17_servicing_loans_match_every_cent_and_certify() {
    let raw = include_str!("../../../contracts/golden-servicing-17/v1/loans.json");
    let doc: Value = serde_json::from_str(raw).expect("valid golden 17 loans JSON");
    let contracts = doc["contracts"].as_object().expect("contracts object");
    let scenarios = doc["scenarios"].as_array().expect("scenarios array");
    assert_eq!(scenarios.len(), 18);

    for sc in scenarios {
        let id = sc["id"].as_str().unwrap();
        let contract_key = sc["contract"].as_str().unwrap();
        let contract = &contracts[contract_key];

        let principal_cents = contract["principalCents"].as_i64().unwrap();
        let annual_rate_pct: f64 = contract["annualRatePct"].as_str().unwrap().parse().unwrap();
        let annual_rate_bps = (annual_rate_pct * 100.0).round() as i64;
        let made = contract["made"].as_str().unwrap();
        let first_due = Ymd::parse(contract["firstDue"].as_str().unwrap()).unwrap();
        let payments_count = contract["payments"].as_u64().unwrap() as u32;
        let payment_cents = contract["paymentCents"].as_i64().unwrap();

        let (billing_model, convention, waterfall_scope) = if contract_key == "A" {
            (
                BillingModel::DailySimpleInterest,
                DayCountConvention::Actual365,
                WaterfallScope::PerBill,
            )
        } else {
            (
                BillingModel::Amortized,
                DayCountConvention::ActualActualIcma,
                WaterfallScope::AllDueBills,
            )
        };

        // Contract A has firstDue 2026-02-15 on a 2026-01-10 origination -> explicit due dates on the 15th
        let due_date_overrides: Vec<ServicingDueDateOverride> = if contract_key == "A" {
            (0..payments_count)
                .map(|k| ServicingDueDateOverride {
                    period: k + 1,
                    due_date: first_due.add_months(k as i32, Some(first_due.day)).to_iso(),
                    reason: "Contract schedule".into(),
                })
                .collect()
        } else {
            vec![]
        };

        // Optional mid-life opening (#35, Loan A13)
        let opening = sc.get("opening").map(|op| ServicingOpeningState {
            as_of: op["asOf"].as_str().unwrap().into(),
            principal_cents: op["principalCents"].as_i64().unwrap(),
            unpaid_interest_cents: op["unpaidInterestCents"].as_i64().unwrap_or(0),
            unpaid_fees_cents: op["unpaidFeesCents"].as_i64().unwrap_or(0),
            unpaid_bills: vec![],
            next_due_date: "2026-05-15".into(),
            payments_left: 21,
            ..Default::default()
        });

        let mut deposits: Vec<ServicingDeposit> = Vec::new();
        let mut fees: Vec<ServicingDatedFee> = Vec::new();
        let mut changes: Vec<ServicingChange> = Vec::new();
        let mut returned_map: HashMap<String, String> = HashMap::new();
        let mut refund_map: HashMap<String, Vec<ServicingRefund>> = HashMap::new();

        for (ev_i, ev) in sc["events"].as_array().unwrap().iter().enumerate() {
            let etype = ev["type"].as_str().unwrap();
            match etype {
                "payment" => {
                    let apply_to: Vec<String> = ev
                        .get("applyTo")
                        .and_then(|v| v.as_array())
                        .map(|arr| {
                            arr.iter()
                                .map(|s| s.as_str().unwrap().to_string())
                                .collect()
                        })
                        .unwrap_or_default();
                    deposits.push(ServicingDeposit {
                        id: ev["id"].as_str().unwrap().into(),
                        effective_date: ev["date"].as_str().unwrap().into(),
                        amount_cents: ev["cents"].as_i64().unwrap(),
                        channel: "ACH".into(),
                        active: true,
                        apply_to,
                        ..Default::default()
                    });
                }
                "returned_payment" => {
                    returned_map.insert(
                        ev["returns"].as_str().unwrap().into(),
                        ev["date"].as_str().unwrap().into(),
                    );
                }
                "refund" => {
                    let of_id = ev["of"].as_str().unwrap().to_string();
                    refund_map.entry(of_id).or_default().push(ServicingRefund {
                        id: format!("RF-{}", ev_i),
                        effective_date: ev["date"].as_str().unwrap().into(),
                        amount_cents: ev["cents"].as_i64().unwrap(),
                        reason: "Overpayment refund".into(),
                        ..Default::default()
                    });
                }
                "fee" => {
                    fees.push(ServicingDatedFee {
                        id: format!("FEE-{}", ev_i),
                        effective_date: ev["date"].as_str().unwrap().into(),
                        amount_cents: ev["cents"].as_i64().unwrap(),
                        kind: DatedFeeKind::Late,
                        label: "Late fee".into(),
                        waived_date: None,
                        entered_date: None,
                        waive_entered_date: None,
                        bill_due_date: None,
                    });
                }
                "skip" => {
                    changes.push(ServicingChange::Skip {
                        id: format!("CH-{}", ev_i),
                        effective_date: ev["date"].as_str().unwrap().into(),
                        due_date: ev["dueDate"].as_str().unwrap().into(),
                        interest: SkipInterestRule::NextPayments,
                        extend_term: true,
                        entered_date: None,
                    });
                }
                "move_due_date" => {
                    changes.push(ServicingChange::DueDate {
                        id: format!("CH-{}", ev_i),
                        effective_date: ev["date"].as_str().unwrap().into(),
                        due_date: ev["dueDate"].as_str().unwrap().into(),
                        new_due_date: ev["firstNewDueDate"].as_str().unwrap().into(),
                        due_day: None,
                        entered_date: None,
                    });
                }
                "rate_change" => {
                    let pct: f64 = ev["annualRatePct"].as_str().unwrap().parse().unwrap();
                    changes.push(ServicingChange::Rate {
                        id: format!("CH-{}", ev_i),
                        effective_date: ev["date"].as_str().unwrap().into(),
                        annual_rate_bps: (pct * 100.0).round() as i64,
                        annual_rate_pct: Some(pct),
                        until: None,
                        payment: RateChangePaymentRule::Keep,
                        entered_date: None,
                        first_due_date: None,
                        ignore_floor: false,
                        ignore_cap: false,
                    });
                }
                "payment_change" => {
                    changes.push(ServicingChange::Payment {
                        id: format!("CH-{}", ev_i),
                        effective_date: ev["date"].as_str().unwrap().into(),
                        payment_cents: ev["cents"].as_i64().unwrap(),
                        first_due_date: ev["firstDue"].as_str().unwrap().into(),
                        last_due_date: ev["lastDue"].as_str().map(|s| s.to_string()),
                        entered_date: None,
                    });
                }
                "interest_stops" => {
                    changes.push(ServicingChange::AccrualSuspend {
                        id: format!("CH-{}", ev_i),
                        effective_date: ev["date"].as_str().unwrap().into(),
                        reason: "Charge-off".into(),
                        entered_date: None,
                    });
                }
                "forgive_rest" => {
                    changes.push(ServicingChange::Forgive {
                        id: format!("CH-{}", ev_i),
                        effective_date: ev["date"].as_str().unwrap().into(),
                        principal_cents: 0,
                        interest_cents: 0,
                        fees_cents: 0,
                        forgive_remaining: true,
                        reason: "Settlement".into(),
                        entered_date: None,
                    });
                }
                other => panic!("Unhandled golden event type {} in {}", other, id),
            }
        }

        for dep in &mut deposits {
            if let Some(rd) = returned_map.get(&dep.id) {
                dep.returned_date = Some(rd.clone());
            }
            if let Some(refs) = refund_map.get(&dep.id) {
                dep.refunds = refs.clone();
            }
        }

        for exp in sc["expected"].as_array().unwrap() {
            let report_date = exp["reportDate"].as_str().unwrap();
            let input = ServicingLoanInput {
                id: id.into(),
                name: sc["title"].as_str().unwrap().into(),
                description: sc.get("note").and_then(|v| v.as_str()).unwrap_or("").into(),
                start_date: made.into(),
                snapshot_date: report_date.into(),
                principal_cents,
                annual_rate_bps,
                annual_rate_pct: Some(annual_rate_pct),
                term_months: payments_count,
                billing_model,
                allocation_strategy: AllocationStrategy::Fifo,
                convention,
                rounding_mode: RoundingMode::RoundHalfUp,
                payment_frequency: PaymentFrequency::Monthly,
                due_date_overrides: due_date_overrides.clone(),
                contract_payment_cents: Some(payment_cents),
                fees_count_toward_delinquency: false,
                fees: fees.clone(),
                changes: changes.clone(),
                opening: opening.clone(),
                waterfall_scope,
                deposits: deposits.clone(),
                ..Default::default()
            };

            let rep = evaluate_servicing_loan(&input)
                .unwrap_or_else(|e| panic!("Loan {} @ {} evaluate failed: {}", id, report_date, e));

            // 1. Check every applied payment split to the EXACT cent!
            let active_traces: Vec<_> = rep
                .deposit_traces
                .iter()
                .filter(|t| t.active && t.applied_as_of_snapshot)
                .collect();
            let exp_payments = exp["payments"].as_array().unwrap();
            assert_eq!(
                active_traces.len(),
                exp_payments.len(),
                "Loan {} @ {}: active deposit count {} != expected {}",
                id,
                report_date,
                active_traces.len(),
                exp_payments.len()
            );
            for (tr, ep) in active_traces.iter().zip(exp_payments.iter()) {
                let eid = ep["id"].as_str().unwrap();
                assert_eq!(tr.deposit_id, eid, "Loan {} @ {}: deposit id mismatch", id, report_date);
                assert_eq!(
                    tr.allocated_fees_cents,
                    ep["feesCents"].as_i64().unwrap(),
                    "Loan {} @ {} payment {}: feesCents mismatch",
                    id, report_date, eid
                );
                assert_eq!(
                    tr.allocated_interest_cents,
                    ep["interestCents"].as_i64().unwrap(),
                    "Loan {} @ {} payment {}: interestCents mismatch",
                    id, report_date, eid
                );
                assert_eq!(
                    tr.allocated_principal_cents,
                    ep["principalCents"].as_i64().unwrap(),
                    "Loan {} @ {} payment {}: principalCents mismatch",
                    id, report_date, eid
                );
                // Note: In Loan A8 on 2026-05-12, `overpaidCents` on the payment row records the original
                // overpayment (5000 = unallocated_excess_cents + refunded_cents), while summary `overpaidCents` is 0.
                assert_eq!(
                    tr.unallocated_excess_cents + tr.refunded_cents,
                    ep["overpaidCents"].as_i64().unwrap(),
                    "Loan {} @ {} payment {}: overpaidCents mismatch",
                    id, report_date, eid
                );
            }

            // 2. Check every report-date summary figure to the EXACT cent!
            assert_eq!(
                rep.summary.remaining_principal_cents,
                exp["principalCents"].as_i64().unwrap(),
                "Loan {} @ {}: principalCents mismatch",
                id, report_date
            );
            assert_eq!(
                rep.summary.accrued_interest_to_snapshot_cents,
                exp["unpaidInterestCents"].as_i64().unwrap(),
                "Loan {} @ {}: unpaidInterestCents mismatch",
                id, report_date
            );
            assert_eq!(
                rep.summary.unpaid_fees_cents,
                exp["unpaidFeesCents"].as_i64().unwrap(),
                "Loan {} @ {}: unpaidFeesCents mismatch",
                id, report_date
            );
            assert_eq!(
                rep.summary.payoff_quote_cents,
                exp["payoffCents"].as_i64().unwrap(),
                "Loan {} @ {}: payoffCents mismatch",
                id, report_date
            );
            assert_eq!(
                rep.summary.total_past_due_cents,
                exp["pastDueCents"].as_i64().unwrap(),
                "Loan {} @ {}: pastDueCents mismatch",
                id, report_date
            );
            assert_eq!(
                rep.highlights.days_past_due,
                exp["daysPastDue"].as_i64().unwrap(),
                "Loan {} @ {}: daysPastDue mismatch",
                id, report_date
            );
            assert_eq!(
                rep.summary.unallocated_overpayment_cents,
                exp["overpaidCents"].as_i64().unwrap(),
                "Loan {} @ {}: overpaidCents mismatch",
                id, report_date
            );
            if let Some(forg) = exp.get("forgivenCents").and_then(|v| v.as_i64()) {
                assert_eq!(
                    rep.summary.total_forgiven_cents, forg,
                    "Loan {} @ {}: forgivenCents mismatch",
                    id, report_date
                );
            }
            if let Some(closed) = exp.get("closed").and_then(|v| v.as_str()) {
                assert!(
                    rep.highlights.is_paid_in_full,
                    "Loan {} @ {}: expected isPaidInFull=true",
                    id, report_date
                );
                assert_eq!(
                    rep.highlights.paid_off_date.as_deref(),
                    Some(closed),
                    "Loan {} @ {}: paidOffDate mismatch",
                    id, report_date
                );
            }

            // 3. ProofCertificate self-consistency MUST pass on every single scenario & report date!
            let cert = certify_servicing_loan(&input)
                .unwrap_or_else(|e| panic!("Loan {} @ {} certify failed: {}", id, report_date, e));
            assert_eq!(
                cert.status,
                "CERTIFIED",
                "Loan {} @ {} cert failed: {:?}",
                id,
                report_date,
                cert.invariants.iter().filter(|i| !i.passed).collect::<Vec<_>>()
            );
            // Contract C (Loan C1) must ALSO match identically under THIRTY_360 (#42 due-day Feb EOM rule!)
            if contract_key == "C" {
                let mut c30 = input.clone();
                c30.convention = DayCountConvention::Thirty360;
                let rep30 = evaluate_servicing_loan(&c30).unwrap();
                assert_eq!(rep30.summary.remaining_principal_cents, rep.summary.remaining_principal_cents);
                assert_eq!(rep30.summary.payoff_quote_cents, rep.summary.payoff_quote_cents);
                assert_eq!(certify_servicing_loan(&c30).unwrap().status, "CERTIFIED");
            }
        }
    }
}
