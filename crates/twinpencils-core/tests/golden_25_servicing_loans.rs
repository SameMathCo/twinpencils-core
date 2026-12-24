//! Golden 25-Loan Servicing Conformance Suite (GitHub Issue #100).
//!
//! Verifies ALL 25 independent exact-fraction scenarios (D1–D4 biweekly, E1–E2 semi-monthly,
//! F1–F3 interest-only, G1–G2 balloon, H1–H8 hardship/modifications/set-aside/returns,
//! K1 odd 46-day first period, M1–M5 monthly-on-balance) across EVERY payment split,
//! EVERY report-date summary, EVERY `lastBill` projected payoff, EVERY `knownOn` snapshot,
//! and runtime ProofCertificate self-consistency to the exact cent.

use serde_json::Value;
use std::collections::HashMap;
use twinpencils_core::calendar::DayCountConvention;
use twinpencils_core::formal_proofs::certify_servicing_loan;
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{
    evaluate_servicing_loan, AddToPrincipalAmount, AllocationStrategy, BillingModel,
    PartialMonthRule, PaymentFrequency, RateChangePaymentRule, ServicingChange,
    ServicingDeposit, ServicingLoanInput, ServicingOpeningState, SetAsideDueOn, SkipInterestRule,
    TermChangePaymentRule, WaterfallScope,
};

#[test]
fn golden_25_servicing_loans_match_every_cent_and_certify() {
    let raw = include_str!("../../../contracts/golden-servicing-25/v1/loans.json");
    let doc: Value = serde_json::from_str(raw).expect("valid golden 25 loans JSON");
    let contracts = doc["contracts"].as_object().expect("contracts object");
    let scenarios = doc["scenarios"].as_array().expect("scenarios array");
    assert_eq!(scenarios.len(), 25);

    for sc in scenarios {
        let id = sc["id"].as_str().unwrap();
        let contract_key = sc["contract"].as_str().unwrap();
        let contract = &contracts[contract_key];

        let method = contract["method"].as_str().unwrap();
        let principal_cents = contract["principalCents"].as_i64().unwrap();
        let annual_rate_pct: f64 = contract["annualRatePct"].as_str().unwrap().parse().unwrap();
        let annual_rate_bps = (annual_rate_pct * 100.0).round() as i64;
        let made = contract["made"].as_str().unwrap();
        let first_due = contract["firstDue"].as_str().unwrap();
        let payments_count = contract["payments"].as_u64().unwrap() as u32;
        let payment_cents = contract["paymentCents"].as_i64().unwrap();
        let io_payments = contract
            .get("interestOnlyPayments")
            .and_then(|v| v.as_u64())
            .unwrap_or(0) as u32;

        let (billing_model, convention) = if method == "daily" {
            (BillingModel::DailySimpleInterest, DayCountConvention::Actual365)
        } else {
            (BillingModel::MonthlyOnBalance, DayCountConvention::Thirty360)
        };

        let (payment_frequency, due_days, first_due_opt) = match contract_key {
            "D" => (PaymentFrequency::BiWeekly, None, Some(first_due.to_string())),
            "E" => (
                PaymentFrequency::SemiMonthly,
                Some([15u8, 31u8]),
                Some(first_due.to_string()),
            ),
            "K" => (PaymentFrequency::Monthly, None, Some(first_due.to_string())),
            _ => (PaymentFrequency::Monthly, None, None),
        };

        let opening = sc.get("opening").map(|op| ServicingOpeningState {
            as_of: op["asOf"].as_str().unwrap().into(),
            principal_cents: op["principalCents"].as_i64().unwrap(),
            unpaid_interest_cents: op["unpaidInterestCents"].as_i64().unwrap_or(0),
            unpaid_fees_cents: op["unpaidFeesCents"].as_i64().unwrap_or(0),
            unpaid_bills: vec![],
            next_due_date: op["nextDue"].as_str().unwrap().into(),
            payments_left: op["paymentsLeft"].as_u64().unwrap() as u32,
            interest_only_periods_left: op
                .get("interestOnlyLeft")
                .and_then(|v| v.as_u64())
                .map(|v| v as u32),
            ..Default::default()
        });

        let mut deposits: Vec<ServicingDeposit> = Vec::new();
        let mut changes: Vec<ServicingChange> = Vec::new();
        let mut returned_map: HashMap<String, (String, Option<String>)> = HashMap::new();
        let mut use_by_days = false;

        for (ev_i, ev) in sc["events"].as_array().unwrap().iter().enumerate() {
            let etype = ev["type"].as_str().unwrap();
            match etype {
                "payment" => {
                    let apply_to: Vec<String> = ev
                        .get("applyTo")
                        .and_then(|v| v.as_array())
                        .map(|arr| arr.iter().map(|s| s.as_str().unwrap().to_string()).collect())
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
                        (
                            ev["date"].as_str().unwrap().into(),
                            ev.get("entered").and_then(|v| v.as_str()).map(|s| s.to_string()),
                        ),
                    );
                }
                "skip" => {
                    changes.push(ServicingChange::Skip {
                        id: format!("CH-{}", ev_i),
                        effective_date: ev["date"].as_str().unwrap().into(),
                        entered_date: None,
                        due_date: ev["dueDate"].as_str().unwrap().into(),
                        interest: SkipInterestRule::NextPayments,
                        extend_term: true,
                    });
                }
                "move_due_date" => {
                    use_by_days = true;
                    changes.push(ServicingChange::DueDate {
                        id: format!("CH-{}", ev_i),
                        effective_date: ev["date"].as_str().unwrap().into(),
                        entered_date: None,
                        due_date: ev["dueDate"].as_str().unwrap().into(),
                        new_due_date: ev["firstNewDueDate"].as_str().unwrap().into(),
                        due_day: None,
                    });
                }
                "payment_change" => {
                    changes.push(ServicingChange::Payment {
                        id: format!("CH-{}", ev_i),
                        effective_date: ev["date"].as_str().unwrap().into(),
                        entered_date: None,
                        payment_cents: ev["cents"].as_i64().unwrap(),
                        first_due_date: ev["firstDue"].as_str().unwrap().into(),
                        last_due_date: ev.get("lastDue").and_then(|v| v.as_str()).map(|s| s.to_string()),
                    });
                }
                "rate_change" => {
                    let pct: f64 = ev["annualRatePct"].as_str().unwrap().parse().unwrap();
                    let ev_date = ev["date"].as_str().unwrap().to_string();
                    if let Some(npc) = ev.get("newPaymentCents").and_then(|v| v.as_i64()) {
                        // Scenario explicitly specifies the agreed payment (e.g. H2: $388.92)
                        changes.push(ServicingChange::Rate {
                            id: format!("CH-{}", ev_i),
                            effective_date: ev_date.clone(),
                            entered_date: None,
                            annual_rate_bps: (pct * 100.0).round() as i64,
                            annual_rate_pct: Some(pct),
                            until: None,
                            payment: RateChangePaymentRule::Keep,
                            first_due_date: None,
                            ignore_floor: false,
                            ignore_cap: false,
                        });
                        changes.push(ServicingChange::Payment {
                            id: format!("CH-{}-PMT", ev_i),
                            effective_date: ev_date.clone(),
                            entered_date: None,
                            payment_cents: npc,
                            first_due_date: ev_date,
                            last_due_date: None,
                        });
                    } else {
                        let rule = if ev.get("newPayment").and_then(|v| v.as_bool()).unwrap_or(false) {
                            RateChangePaymentRule::Recalculate
                        } else {
                            RateChangePaymentRule::Keep
                        };
                        changes.push(ServicingChange::Rate {
                            id: format!("CH-{}", ev_i),
                            effective_date: ev_date,
                            entered_date: None,
                            annual_rate_bps: (pct * 100.0).round() as i64,
                            annual_rate_pct: Some(pct),
                            until: None,
                            payment: rule,
                            first_due_date: None,
                            ignore_floor: false,
                            ignore_cap: false,
                        });
                    }
                }
                "add_payments" => {
                    let rule = if ev.get("newPayment").and_then(|v| v.as_bool()).unwrap_or(false) {
                        TermChangePaymentRule::Recalculate
                    } else {
                        TermChangePaymentRule::Keep
                    };
                    changes.push(ServicingChange::Term {
                        id: format!("CH-{}", ev_i),
                        effective_date: ev["date"].as_str().unwrap().into(),
                        entered_date: None,
                        add_payments: ev["payments"].as_u64().unwrap() as u32,
                        payment: rule,
                        first_due_date: None,
                    });
                }
                "missed_to_end" => {
                    changes.push(ServicingChange::ReAge {
                        id: format!("CH-{}", ev_i),
                        effective_date: ev["date"].as_str().unwrap().into(),
                        entered_date: None,
                        move_missed_to_end: true,
                        reason: "Hardship re-age".into(),
                    });
                }
                "interest_to_principal" => {
                    changes.push(ServicingChange::AddToPrincipal {
                        id: format!("CH-{}", ev_i),
                        effective_date: ev["date"].as_str().unwrap().into(),
                        entered_date: None,
                        interest_cents: Some(AddToPrincipalAmount::All),
                        fees_cents: None,
                        reason: "Hardship capitalization".into(),
                    });
                }
                "set_aside" => {
                    changes.push(ServicingChange::SetAside {
                        id: format!("CH-{}", ev_i),
                        effective_date: ev["date"].as_str().unwrap().into(),
                        entered_date: None,
                        principal_cents: ev["cents"].as_i64().unwrap(),
                        interest_cents: 0,
                        due_on: SetAsideDueOn::LastBill,
                        reason: "Hardship set-aside".into(),
                    });
                }
                "interest_stops" => {
                    changes.push(ServicingChange::AccrualSuspend {
                        id: format!("CH-{}", ev_i),
                        effective_date: ev["date"].as_str().unwrap().into(),
                        entered_date: None,
                        reason: "Forbearance".into(),
                    });
                }
                "interest_starts" => {
                    changes.push(ServicingChange::AccrualResume {
                        id: format!("CH-{}", ev_i),
                        effective_date: ev["date"].as_str().unwrap().into(),
                        entered_date: None,
                        reason: "Resume accrual".into(),
                    });
                }
                other => panic!("Unhandled golden-25 event type {} in {}", other, id),
            }
        }

        for dep in &mut deposits {
            if let Some((rd, red)) = returned_map.get(&dep.id) {
                dep.returned_date = Some(rd.clone());
                dep.return_entered_date = red.clone();
            }
        }

        for exp in sc["expected"].as_array().unwrap() {
            let report_date = exp["reportDate"].as_str().unwrap();
            let known_on = exp.get("knownOn").and_then(|v| v.as_str()).map(|s| s.to_string());
            let input = ServicingLoanInput {
                id: id.into(),
                name: sc["title"].as_str().unwrap().into(),
                start_date: made.into(),
                snapshot_date: report_date.into(),
                as_known_on_date: known_on.clone(),
                principal_cents,
                annual_rate_bps,
                annual_rate_pct: Some(annual_rate_pct),
                term_months: payments_count,
                billing_model,
                allocation_strategy: AllocationStrategy::Fifo,
                convention,
                rounding_mode: RoundingMode::RoundHalfUp,
                payment_frequency,
                interest_only_periods: io_payments,
                first_due_date: first_due_opt.clone(),
                due_days,
                contract_payment_cents: Some(payment_cents),
                fees_count_toward_delinquency: false,
                partial_months: if use_by_days {
                    PartialMonthRule::ByDays
                } else {
                    PartialMonthRule::Whole
                },
                changes: changes.clone(),
                opening: opening.clone(),
                waterfall_scope: WaterfallScope::PerBill,
                deposits: deposits.clone(),
                ..Default::default()
            };

            let rep = evaluate_servicing_loan(&input).unwrap_or_else(|e| {
                panic!("Loan {} @ {} (knownOn={:?}) failed: {}", id, report_date, known_on, e)
            });

            // 1. Check every applied payment split to the exact cent
            let active_traces: Vec<_> = rep
                .deposit_traces
                .iter()
                .filter(|t| t.active && t.applied_as_of_snapshot)
                .collect();
            let exp_payments = exp["payments"].as_array().unwrap();
            assert_eq!(
                active_traces.len(),
                exp_payments.len(),
                "Loan {} @ {} (knownOn={:?}): active deposit count {} != {}",
                id,
                report_date,
                known_on,
                active_traces.len(),
                exp_payments.len()
            );
            for (tr, ep) in active_traces.iter().zip(exp_payments.iter()) {
                let eid = ep["id"].as_str().unwrap();
                assert_eq!(tr.deposit_id, eid, "Loan {} @ {}: deposit id mismatch", id, report_date);
                assert_eq!(
                    tr.allocated_fees_cents,
                    ep["feesCents"].as_i64().unwrap(),
                    "Loan {} @ {} {}: feesCents mismatch",
                    id, report_date, eid
                );
                assert_eq!(
                    tr.allocated_interest_cents,
                    ep["interestCents"].as_i64().unwrap(),
                    "Loan {} @ {} {}: interestCents mismatch",
                    id, report_date, eid
                );
                assert_eq!(
                    tr.allocated_principal_cents,
                    ep["principalCents"].as_i64().unwrap(),
                    "Loan {} @ {} {}: principalCents mismatch",
                    id, report_date, eid
                );
                assert_eq!(
                    tr.unallocated_excess_cents + tr.refunded_cents,
                    ep["overpaidCents"].as_i64().unwrap(),
                    "Loan {} @ {} {}: overpaidCents mismatch",
                    id, report_date, eid
                );
            }

            // 2. Check every report-date summary figure to the exact cent
            assert_eq!(
                rep.summary.remaining_principal_cents,
                exp["principalCents"].as_i64().unwrap(),
                "Loan {} @ {} (knownOn={:?}): principalCents mismatch",
                id, report_date, known_on
            );
            assert_eq!(
                rep.summary.accrued_interest_to_snapshot_cents,
                exp["unpaidInterestCents"].as_i64().unwrap(),
                "Loan {} @ {} (knownOn={:?}): unpaidInterestCents mismatch",
                id, report_date, known_on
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
                "Loan {} @ {} (knownOn={:?}): payoffCents mismatch",
                id, report_date, known_on
            );
            assert_eq!(
                rep.summary.total_past_due_cents,
                exp["pastDueCents"].as_i64().unwrap(),
                "Loan {} @ {} (knownOn={:?}): pastDueCents mismatch",
                id, report_date, known_on
            );
            assert_eq!(
                rep.highlights.days_past_due,
                exp["daysPastDue"].as_i64().unwrap(),
                "Loan {} @ {} (knownOn={:?}): daysPastDue mismatch",
                id, report_date, known_on
            );
            assert_eq!(
                rep.summary.unallocated_overpayment_cents,
                exp["overpaidCents"].as_i64().unwrap(),
                "Loan {} @ {}: overpaidCents mismatch",
                id, report_date
            );
            if let Some(sa) = exp.get("setAsideCents").and_then(|v| v.as_i64()) {
                assert_eq!(
                    rep.summary.set_aside_cents, sa,
                    "Loan {} @ {}: setAsideCents mismatch",
                    id, report_date
                );
            }
            if let Some(lb) = exp.get("lastBill").and_then(|v| v.as_object()) {
                assert_eq!(
                    rep.summary.projected_payoff_date.as_deref(),
                    lb["date"].as_str(),
                    "Loan {} @ {}: lastBill.date mismatch",
                    id, report_date
                );
                assert_eq!(
                    rep.summary.projected_final_payment_cents,
                    lb["cents"].as_i64(),
                    "Loan {} @ {}: lastBill.cents mismatch",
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

            // 3. ProofCertificate self-consistency MUST pass on every scenario & report date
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
        }
    }
}
