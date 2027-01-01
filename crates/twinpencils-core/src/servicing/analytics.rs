use super::engine::{
    evaluate_servicing_loan, evaluate_servicing_loan_inner, evaluate_servicing_loan_uncertified,
    evaluate_servicing_loan_with_opts,
};
use super::helpers::*;
use super::types::*;
use crate::calendar::{days_between_convention, DayCountConvention};
use crate::date::{days_in_year, Ymd};
use crate::dsi::DsiInterestRoundingRule;
use crate::rounding::{round_rational, RoundingMode};
use crate::{checked_add_i64, checked_sub_i64, i128_to_i64_checked, MAX_MONETARY_CENTS};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};

/// Generate an exact day-by-day payoff letter schedule from `from_iso` through `through_iso` (#40).
/// Avoids rounded per-diem drift by computing exact daily payoffs across every calendar day in range (max 366 days).
pub fn generate_payoff_schedule(
    input: &ServicingLoanInput,
    from_iso: &str,
    through_iso: &str,
) -> Result<PayoffScheduleReport, String> {
    let from = Ymd::parse(from_iso).ok_or_else(|| format!("Invalid fromDate: {}", from_iso))?;
    let through = Ymd::parse(through_iso).ok_or_else(|| format!("Invalid throughDate: {}", through_iso))?;
    if through < from {
        return Err("throughDate must be on or after fromDate".into());
    }
    let span = from.days_between(through);
    if span > 366 {
        return Err("Payoff schedule span cannot exceed 366 days".into());
    }
    if can_use_payoff_fast_path(input, from, through) {
        let mut fast_in = input.clone();
        fast_in.snapshot_date = from.to_iso();
        fast_in.include = Some(vec![ServicingReportSection::Summary]);
        let mut fast_days: Option<Vec<PayoffScheduleDay>> = None;
        let _ = evaluate_servicing_loan_inner(
            &fast_in,
            true,
            Some((through, &mut fast_days)),
            None,
            None,
            &[],
        )?;
        if let Some(days) = fast_days {
            return Ok(PayoffScheduleReport {
                core_version: env!("CARGO_PKG_VERSION").to_string(),
                loan_id: input.id.clone(),
                from_date: from.to_iso(),
                through_date: through.to_iso(),
                days,
            });
        }
    }
    let mut days = Vec::with_capacity((span + 1) as usize);
    for offset in 0..=span {
        let d = from.add_days(offset);
        let mut cloned = input.clone();
        cloned.snapshot_date = d.to_iso();
        cloned.include = Some(vec![ServicingReportSection::Summary]);
        let rep = evaluate_servicing_loan_with_opts(&cloned, true)?;
        days.push(PayoffScheduleDay {
            date: d.to_iso(),
            remaining_principal_cents: rep.summary.remaining_principal_cents,
            accrued_interest_cents: rep.summary.accrued_interest_to_snapshot_cents,
            unpaid_fees_cents: rep.summary.unpaid_fees_cents,
            payoff_quote_cents: rep.summary.payoff_quote_cents,
        });
    }
    Ok(PayoffScheduleReport {
        core_version: env!("CARGO_PKG_VERSION").to_string(),
        loan_id: input.id.clone(),
        from_date: from.to_iso(),
        through_date: through.to_iso(),
        days,
    })
}

/// Evaluate a batch of servicing loans in one call, returning per-loan `OK` / `ERROR` items and portfolio totals without aborting (#40, #90).
pub fn evaluate_servicing_portfolio(inputs: &[ServicingLoanInput]) -> ServicingPortfolioReport {
    evaluate_servicing_portfolio_with_options(inputs, None)
}

/// Evaluate a batch of servicing loans with optional section projection (`include`) and portfolio roll-up totals (#90).
pub fn evaluate_servicing_portfolio_with_options(
    inputs: &[ServicingLoanInput],
    options: Option<&ServicingPortfolioOptions>,
) -> ServicingPortfolioReport {
    let mut items = Vec::with_capacity(inputs.len());
    let mut succeeded = 0usize;
    let mut failed = 0usize;
    let mut totals = ServicingPortfolioTotals::default();
    let batch_include = options.and_then(|o| o.include.as_ref());
    let batch_certify = options.is_some_and(|o| o.certify);
    let mut seen_ids = std::collections::HashSet::with_capacity(inputs.len());
    for inp in inputs {
        if !inp.id.is_empty() && !seen_ids.insert(inp.id.clone()) {
            failed += 1;
            items.push(ServicingPortfolioItem::Error {
                loan_id: inp.id.clone(),
                error: format!("Duplicate loan ID '{}' in portfolio", inp.id),
            });
            continue;
        }
        let mut owned;
        let need_inc = batch_include.is_some() && inp.include.is_none();
        let need_cert = batch_certify && !inp.certify;
        let target: &ServicingLoanInput = if need_inc || need_cert {
            owned = inp.clone();
            if need_inc {
                if let Some(inc) = batch_include {
                    owned.include = Some(inc.clone());
                }
            }
            if need_cert {
                owned.certify = true;
            }
            &owned
        } else {
            inp
        };
        match evaluate_servicing_loan(target) {
            Ok(rep) => {
                succeeded += 1;
                totals.loan_count += 1;
                totals.remaining_principal_cents = totals
                    .remaining_principal_cents
                    .saturating_add(rep.summary.remaining_principal_cents);
                totals.set_aside_cents = totals
                    .set_aside_cents
                    .saturating_add(rep.summary.set_aside_cents);
                totals.accrued_interest_cents = totals
                    .accrued_interest_cents
                    .saturating_add(rep.summary.accrued_interest_to_snapshot_cents);
                totals.unpaid_fees_cents = totals
                    .unpaid_fees_cents
                    .saturating_add(rep.summary.unpaid_fees_cents);
                totals.total_past_due_cents = totals
                    .total_past_due_cents
                    .saturating_add(rep.summary.total_past_due_cents);
                totals.payoff_quote_cents = totals
                    .payoff_quote_cents
                    .saturating_add(rep.summary.payoff_quote_cents);
                items.push(ServicingPortfolioItem::Ok {
                    loan_id: inp.id.clone(),
                    report: Box::new(rep),
                });
            }
            Err(e) => {
                failed += 1;
                items.push(ServicingPortfolioItem::Error {
                    loan_id: inp.id.clone(),
                    error: e,
                });
            }
        }
    }
    ServicingPortfolioReport {
        core_version: env!("CARGO_PKG_VERSION").to_string(),
        total_loans: inputs.len(),
        succeeded,
        failed,
        totals,
        items,
    }
}

/// Evaluate a batch of raw JSON loan values so one malformed/misspelled/wrong-type loan NEVER aborts the portfolio (#103).
pub fn evaluate_servicing_portfolio_values(
    values: &[serde_json::Value],
    options: Option<&ServicingPortfolioOptions>,
) -> ServicingPortfolioReport {
    let mut items = Vec::with_capacity(values.len());
    let mut succeeded = 0usize;
    let mut failed = 0usize;
    let mut totals = ServicingPortfolioTotals::default();
    let batch_include = options.and_then(|o| o.include.as_ref());
    let batch_certify = options.is_some_and(|o| o.certify);

    let mut seen_ids = std::collections::HashSet::with_capacity(values.len());
    for (idx, val) in values.iter().enumerate() {
        let fallback_id = val
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("loans[{}]", idx));
        match diagnose_json_value_error::<ServicingLoanInput>(val, &format!("{} (index {})", fallback_id, idx)) {
            Ok(mut inp) => {
                if !inp.id.is_empty() && !seen_ids.insert(inp.id.clone()) {
                    failed += 1;
                    items.push(ServicingPortfolioItem::Error {
                        loan_id: inp.id.clone(),
                        error: format!("Duplicate loan ID '{}' in portfolio", inp.id),
                    });
                    continue;
                }
                if inp.include.is_none() {
                    if let Some(inc) = batch_include {
                        inp.include = Some(inc.clone());
                    }
                }
                if batch_certify {
                    inp.certify = true;
                }
                match evaluate_servicing_loan(&inp) {
                    Ok(rep) => {
                        succeeded += 1;
                        totals.loan_count += 1;
                        totals.remaining_principal_cents = totals
                            .remaining_principal_cents
                            .saturating_add(rep.summary.remaining_principal_cents);
                        totals.set_aside_cents = totals
                            .set_aside_cents
                            .saturating_add(rep.summary.set_aside_cents);
                        totals.accrued_interest_cents = totals
                            .accrued_interest_cents
                            .saturating_add(rep.summary.accrued_interest_to_snapshot_cents);
                        totals.unpaid_fees_cents = totals
                            .unpaid_fees_cents
                            .saturating_add(rep.summary.unpaid_fees_cents);
                        totals.total_past_due_cents = totals
                            .total_past_due_cents
                            .saturating_add(rep.summary.total_past_due_cents);
                        totals.payoff_quote_cents = totals
                            .payoff_quote_cents
                            .saturating_add(rep.summary.payoff_quote_cents);
                        items.push(ServicingPortfolioItem::Ok {
                            loan_id: inp.id,
                            report: Box::new(rep),
                        });
                    }
                    Err(e) => {
                        failed += 1;
                        items.push(ServicingPortfolioItem::Error {
                            loan_id: if inp.id.is_empty() { fallback_id } else { inp.id },
                            error: e,
                        });
                    }
                }
            }
            Err(detail) => {
                failed += 1;
                items.push(ServicingPortfolioItem::Error {
                    loan_id: fallback_id,
                    error: detail,
                });
            }
        }
    }

    ServicingPortfolioReport {
        core_version: env!("CARGO_PKG_VERSION").to_string(),
        total_loans: values.len(),
        succeeded,
        failed,
        totals,
        items,
    }
}

/// One side of a `compareInterestMethods` comparison (#58).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompareInterestMethodRule {
    #[serde(default)]
    pub label: Option<String>,
    #[serde(default)]
    pub billing_model: Option<BillingModel>,
    #[serde(default)]
    pub convention: Option<DayCountConvention>,
    #[serde(default)]
    pub rounding_mode: Option<RoundingMode>,
    #[serde(default)]
    pub early_payment_window_days: Option<u32>,
    #[serde(default)]
    pub partial_months: Option<PartialMonthRule>,
    #[serde(default)]
    pub credit_unused_days_on_payoff: Option<UnusedDaysCredit>,
    #[serde(default)]
    pub early_installments: Option<EarlyInstallmentRule>,
    #[serde(default)]
    pub interest_rounding_rule: Option<DsiInterestRoundingRule>,
    #[serde(default)]
    pub regular_payments_count_from: Option<RegularPaymentCountRule>,
}

/// Input for `compare_interest_methods` (#58).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct CompareInterestMethodsInput {
    pub loan: ServicingLoanInput,
    #[serde(default)]
    pub deposits: Vec<ServicingDeposit>,
    pub a: CompareInterestMethodRule,
    pub b: CompareInterestMethodRule,
    #[serde(default)]
    pub close_on: Option<String>,
}

/// Per-payment side-by-side comparison row emitted by `compare_interest_methods` (#58).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComparedPaymentRow {
    pub deposit_id: String,
    pub effective_date: String,
    pub is_closing_payoff: bool,
    pub a_interest_cents: i64,
    pub b_interest_cents: i64,
    pub interest_diff_cents: i64,
    pub a_principal_cents: i64,
    pub b_principal_cents: i64,
    pub principal_diff_cents: i64,
    pub a_balance_after_cents: i64,
    pub b_balance_after_cents: i64,
    pub balance_diff_cents: i64,
    pub cause: Option<String>,
}

/// Payoff comparison when `closeOn` is supplied (#58).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ComparedPayoffSummary {
    pub close_on: String,
    pub a_payoff_cents: i64,
    pub b_payoff_cents: i64,
    pub payoff_diff_cents: i64,
    pub a_payoff_interest_cents: i64,
    pub b_payoff_interest_cents: i64,
    pub payoff_interest_diff_cents: i64,
}

/// Full side-by-side report returned by `compare_interest_methods` (#58).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CompareInterestMethodsReport {
    pub core_version: String,
    pub loan_id: String,
    pub a_label: String,
    pub b_label: String,
    pub snapshot_date: String,
    pub payments: Vec<ComparedPaymentRow>,
    pub a_total_interest_cents: i64,
    pub b_total_interest_cents: i64,
    pub total_interest_diff_cents: i64,
    pub a_ending_principal_cents: i64,
    pub b_ending_principal_cents: i64,
    pub ending_principal_diff_cents: i64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub payoff: Option<ComparedPayoffSummary>,
}

pub(super) fn apply_compare_rule(base: &ServicingLoanInput, rule: &CompareInterestMethodRule) -> ServicingLoanInput {
    let mut out = base.clone();
    if let Some(bm) = rule.billing_model {
        out.billing_model = bm;
    }
    drop_options_without_effect(&mut out);
    if let Some(conv) = rule.convention {
        out.convention = conv;
    }
    if let Some(rm) = rule.rounding_mode {
        out.rounding_mode = rm;
    }
    if let Some(epw) = rule.early_payment_window_days {
        out.early_payment_window_days = Some(epw);
    }
    if let Some(pm) = rule.partial_months {
        out.partial_months = pm;
    }
    if let Some(cu) = rule.credit_unused_days_on_payoff {
        out.credit_unused_days_on_payoff = cu;
    }
    if let Some(ei) = rule.early_installments {
        out.early_installments = ei;
    }
    if let Some(irr) = rule.interest_rounding_rule {
        out.interest_rounding_rule = irr;
    }
    if let Some(from) = rule.regular_payments_count_from {
        out.regular_payments_count_from = from;
    }
    out
}

#[allow(clippy::too_many_arguments)]
pub(super) fn classify_compare_cause(
    eff: Ymd,
    is_closing_payoff: bool,
    interest_diff: i64,
    prev_balance_diff: i64,
    oldest_bill_due: Option<Ymd>,
    due_dates: &[Ymd],
    dep_amount: i64,
    regular_pmt: i64,
    a_conv: DayCountConvention,
    b_conv: DayCountConvention,
    a_bm: BillingModel,
    b_bm: BillingModel,
) -> Option<String> {
    if interest_diff == 0 {
        return None;
    }
    if is_closing_payoff {
        return Some("Payoff stub accrual / balance carry-over difference".into());
    }
    // Issue #75.1: Compare against the oldest bill paid by this deposit (never a later upcoming bill just because it's closer!)
    let target_due = oldest_bill_due
        .or_else(|| due_dates.iter().min_by_key(|&&d| (d.days_between(eff)).abs()).copied());
    if let Some(due_d) = target_due {
        let delta_days = due_d.days_between(eff);
        if delta_days > 0 {
            return Some(format!("Late payment ({}d after due date {})", delta_days, due_d));
        }
        if delta_days < 0 {
            return Some(format!("Early payment ({}d before due date {})", -delta_days, due_d));
        }
    }
    if regular_pmt > 0 && dep_amount > regular_pmt {
        return Some("Extra principal payment".into());
    }
    if prev_balance_diff != 0 && a_bm != b_bm {
        return Some("Prior balance divergence & billing-model accrual difference".into());
    }
    if a_conv != b_conv {
        return Some(format!("Day-count convention difference ({:?} vs {:?})", a_conv, b_conv));
    }
    if a_bm != b_bm {
        return Some(format!("Billing model difference ({:?} vs {:?})", a_bm, b_bm));
    }
    Some("Rounding or odd-period difference".into())
}

/// Compare two interest-calculation rule sets (`a` vs `b`) on the same loan and payment history (#58).
pub fn compare_interest_methods(
    input: &CompareInterestMethodsInput,
) -> Result<CompareInterestMethodsReport, String> {
    let mut base = input.loan.clone();
    if !input.deposits.is_empty() {
        base.deposits = input.deposits.clone();
    }
    let snapshot_date = if let Some(ref c) = input.close_on {
        Ymd::parse(c).ok_or_else(|| format!("Invalid closeOn date: {}", c))?;
        c.clone()
    } else if !base.snapshot_date.trim().is_empty() {
        base.snapshot_date.clone()
    } else {
        base.deposits
            .iter()
            .map(|d| d.effective_date.as_str())
            .max()
            .unwrap_or(base.start_date.as_str())
            .to_string()
    };
    base.snapshot_date = snapshot_date.clone();

    let mut loan_a = apply_compare_rule(&base, &input.a);
    let mut loan_b = apply_compare_rule(&base, &input.b);

    let a_label = input
        .a
        .label
        .clone()
        .unwrap_or_else(|| format!("{:?}/{:?}", loan_a.billing_model, loan_a.convention));
    let b_label = input
        .b
        .label
        .clone()
        .unwrap_or_else(|| format!("{:?}/{:?}", loan_b.billing_model, loan_b.convention));

    let rep_a_pre = evaluate_servicing_loan_uncertified(&loan_a)?;
    let rep_b_pre = evaluate_servicing_loan_uncertified(&loan_b)?;

    let (rep_a, rep_b, payoff_summary) = if let Some(ref close_on) = input.close_on {
        let quote_a = rep_a_pre.summary.payoff_quote_cents;
        let quote_b = rep_b_pre.summary.payoff_quote_cents;
        if quote_a > 0 {
            loan_a.deposits.push(ServicingDeposit {
                id: "PAYOFF".into(),
                effective_date: close_on.clone(),
                amount_cents: quote_a,
                ..Default::default()
            });
        }
        if quote_b > 0 {
            loan_b.deposits.push(ServicingDeposit {
                id: "PAYOFF".into(),
                effective_date: close_on.clone(),
                amount_cents: quote_b,
                ..Default::default()
            });
        }
        let closed_a = evaluate_servicing_loan_uncertified(&loan_a)?;
        let closed_b = evaluate_servicing_loan_uncertified(&loan_b)?;
        let a_po_int = closed_a
            .deposit_traces
            .iter()
            .find(|t| t.deposit_id == "PAYOFF")
            .map(|t| t.allocated_interest_cents)
            .unwrap_or(0);
        let b_po_int = closed_b
            .deposit_traces
            .iter()
            .find(|t| t.deposit_id == "PAYOFF")
            .map(|t| t.allocated_interest_cents)
            .unwrap_or(0);
        let ps = ComparedPayoffSummary {
            close_on: close_on.clone(),
            a_payoff_cents: quote_a,
            b_payoff_cents: quote_b,
            payoff_diff_cents: quote_a - quote_b,
            a_payoff_interest_cents: a_po_int,
            b_payoff_interest_cents: b_po_int,
            payoff_interest_diff_cents: a_po_int - b_po_int,
        };
        (closed_a, closed_b, Some(ps))
    } else {
        (rep_a_pre, rep_b_pre, None)
    };

    let due_dates: Vec<Ymd> = rep_a
        .bills
        .iter()
        .filter_map(|b| Ymd::parse(&b.due_date))
        .collect();
    let reg_pmt = rep_a.summary.regular_payment_cents;

    let mut payments = Vec::with_capacity(rep_a.deposit_traces.len().max(rep_b.deposit_traces.len()));
    let mut prev_bal_diff = 0i64;
    for (ta, tb) in rep_a.deposit_traces.iter().zip(rep_b.deposit_traces.iter()) {
        let is_po = input.close_on.is_some() && ta.deposit_id == "PAYOFF";
        let int_diff = ta.allocated_interest_cents - tb.allocated_interest_cents;
        let prin_diff = ta.allocated_principal_cents - tb.allocated_principal_cents;
        let bal_diff = ta.loan_principal_after_cents - tb.loan_principal_after_cents;
        let eff = Ymd::parse(&ta.effective_date).unwrap_or(Ymd { year: 2000, month: 1, day: 1 });
        let oldest_bill_due = ta
            .bill_allocations
            .iter()
            .filter_map(|a| Ymd::parse(&a.due_date))
            .min()
            .or_else(|| tb.bill_allocations.iter().filter_map(|a| Ymd::parse(&a.due_date)).min());
        let cause = classify_compare_cause(
            eff,
            is_po,
            int_diff,
            prev_bal_diff,
            oldest_bill_due,
            &due_dates,
            ta.gross_amount_cents,
            reg_pmt,
            loan_a.convention,
            loan_b.convention,
            loan_a.billing_model,
            loan_b.billing_model,
        );
        payments.push(ComparedPaymentRow {
            deposit_id: ta.deposit_id.clone(),
            effective_date: ta.effective_date.clone(),
            is_closing_payoff: is_po,
            a_interest_cents: ta.allocated_interest_cents,
            b_interest_cents: tb.allocated_interest_cents,
            interest_diff_cents: int_diff,
            a_principal_cents: ta.allocated_principal_cents,
            b_principal_cents: tb.allocated_principal_cents,
            principal_diff_cents: prin_diff,
            a_balance_after_cents: ta.loan_principal_after_cents,
            b_balance_after_cents: tb.loan_principal_after_cents,
            balance_diff_cents: bal_diff,
            cause,
        });
        prev_bal_diff = bal_diff;
    }

    let a_total_int = rep_a.summary.total_paid_interest_cents;
    let b_total_int = rep_b.summary.total_paid_interest_cents;
    let a_end_prin = rep_a.summary.remaining_principal_cents;
    let b_end_prin = rep_b.summary.remaining_principal_cents;

    Ok(CompareInterestMethodsReport {
        core_version: env!("CARGO_PKG_VERSION").to_string(),
        loan_id: base.id,
        a_label,
        b_label,
        snapshot_date,
        payments,
        a_total_interest_cents: a_total_int,
        b_total_interest_cents: b_total_int,
        total_interest_diff_cents: a_total_int - b_total_int,
        a_ending_principal_cents: a_end_prin,
        b_ending_principal_cents: b_end_prin,
        ending_principal_diff_cents: a_end_prin - b_end_prin,
        payoff: payoff_summary,
    })
}

/// Flexible JSON entry point for `compare_interest_methods` allowing `loan` to omit fields supplied by `a`/`b`/`closeOn`/`deposits` (#58).
pub fn compare_interest_methods_from_json(json: &str) -> Result<CompareInterestMethodsReport, String> {
    let mut root: serde_json::Value =
        serde_json::from_str(json).map_err(|e| format!("Invalid compareInterestMethods JSON: {}", e))?;
    let obj = root
        .as_object_mut()
        .ok_or_else(|| "compareInterestMethods input must be a JSON object".to_string())?;
    let close_on = obj.get("closeOn").and_then(|v| v.as_str()).map(|s| s.to_string());
    let deposits_val = obj.get("deposits").cloned();
    let a_val = obj.get("a").cloned().unwrap_or(serde_json::Value::Null);
    if let Some(loan_obj) = obj.get_mut("loan").and_then(|v| v.as_object_mut()) {
        if !loan_obj.contains_key("id") {
            loan_obj.insert("id".into(), serde_json::Value::String("compare".into()));
        }
        if !loan_obj.contains_key("name") {
            loan_obj.insert("name".into(), serde_json::Value::String("Compare Interest Methods".into()));
        }
        if !loan_obj.contains_key("billingModel") {
            let bm = a_val
                .get("billingModel")
                .cloned()
                .unwrap_or_else(|| serde_json::Value::String("DAILY_SIMPLE_INTEREST".into()));
            loan_obj.insert("billingModel".into(), bm);
        }
        if !loan_obj.contains_key("convention") {
            let conv = a_val
                .get("convention")
                .cloned()
                .unwrap_or_else(|| serde_json::Value::String("THIRTY_360".into()));
            loan_obj.insert("convention".into(), conv);
        }
        if !loan_obj.contains_key("allocationStrategy") {
            loan_obj.insert("allocationStrategy".into(), serde_json::Value::String("FIFO".into()));
        }
        if !loan_obj.contains_key("roundingMode") {
            let rm = a_val
                .get("roundingMode")
                .cloned()
                .unwrap_or_else(|| serde_json::Value::String("ROUND_HALF_UP".into()));
            loan_obj.insert("roundingMode".into(), rm);
        }
        if !loan_obj.contains_key("snapshotDate") {
            let fallback = close_on
                .clone()
                .or_else(|| {
                    deposits_val
                        .as_ref()
                        .and_then(|v| v.as_array())
                        .and_then(|arr| {
                            arr.iter()
                                .filter_map(|d| d.get("effectiveDate").and_then(|s| s.as_str()))
                                .max()
                                .map(|s| s.to_string())
                        })
                })
                .or_else(|| loan_obj.get("startDate").and_then(|v| v.as_str()).map(|s| s.to_string()))
                .unwrap_or_else(|| "2026-01-01".into());
            loan_obj.insert("snapshotDate".into(), serde_json::Value::String(fallback));
        }
    }
    let parsed: CompareInterestMethodsInput =
        serde_json::from_value(root).map_err(|e| format!("Invalid compareInterestMethods input: {}", e))?;
    compare_interest_methods(&parsed)
}

// ==================== ISSUE #89: MONTH-END TOTALS & CLOSED-MONTH CORRECTIONS ====================

/// Activity or prior-period correction breakdown for one ledger bucket (principal, interest, or fees) (#89).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonthEndBucketActivity {
    pub charged_cents: i64,
    pub paid_cents: i64,
    pub forgiven_cents: i64,
    pub waived_cents: i64,
    pub refunded_cents: i64,
    pub corrected_cents: i64,
    /// Exact net change: `charged - paid - forgiven - waived + corrected`.
    pub net_change_cents: i64,
}

impl MonthEndBucketActivity {
    fn add_assign(&mut self, other: &Self) -> Result<(), String> {
        self.charged_cents = checked_add_i64(self.charged_cents, other.charged_cents, "monthEnd.charged")?;
        self.paid_cents = checked_add_i64(self.paid_cents, other.paid_cents, "monthEnd.paid")?;
        self.forgiven_cents = checked_add_i64(self.forgiven_cents, other.forgiven_cents, "monthEnd.forgiven")?;
        self.waived_cents = checked_add_i64(self.waived_cents, other.waived_cents, "monthEnd.waived")?;
        self.refunded_cents = checked_add_i64(self.refunded_cents, other.refunded_cents, "monthEnd.refunded")?;
        self.corrected_cents = checked_add_i64(self.corrected_cents, other.corrected_cents, "monthEnd.corrected")?;
        self.net_change_cents = checked_add_i64(self.net_change_cents, other.net_change_cents, "monthEnd.netChange")?;
        Ok(())
    }
}

/// Complete roll-forward for one ledger bucket: `opening + corrections.netChange + activity.netChange == closing` (#89).
#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonthEndBucketRollforward {
    pub opening_cents: i64,
    pub corrections: MonthEndBucketActivity,
    pub activity: MonthEndBucketActivity,
    pub closing_cents: i64,
}

impl MonthEndBucketRollforward {
    fn add_assign(&mut self, other: &Self) -> Result<(), String> {
        self.opening_cents = checked_add_i64(self.opening_cents, other.opening_cents, "monthEnd.opening")?;
        self.corrections.add_assign(&other.corrections)?;
        self.activity.add_assign(&other.activity)?;
        self.closing_cents = checked_add_i64(self.closing_cents, other.closing_cents, "monthEnd.closing")?;
        Ok(())
    }
}

/// Input for `month_end_totals` (#89).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MonthEndTotalsInput {
    pub loan: ServicingLoanInput,
    pub from: String,
    pub through: String,
    #[serde(default)]
    pub entered_through: Option<String>,
}

/// Accounting roll-forward report for a single loan over `[from, through]` (#89).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonthEndTotalsReport {
    pub core_version: String,
    pub loan_id: String,
    pub from: String,
    pub through: String,
    pub entered_through: String,
    pub principal: MonthEndBucketRollforward,
    pub interest: MonthEndBucketRollforward,
    pub fees: MonthEndBucketRollforward,
}

/// Input for `month_end_portfolio_totals` (#89).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct MonthEndPortfolioTotalsInput {
    pub loans: Vec<serde_json::Value>,
    pub from: String,
    pub through: String,
    #[serde(default)]
    pub entered_through: Option<String>,
}

/// Per-loan outcome inside `MonthEndPortfolioTotalsReport` (#89).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(tag = "status", rename_all = "SCREAMING_SNAKE_CASE")]
pub enum MonthEndPortfolioItem {
    #[serde(rename_all = "camelCase")]
    Ok {
        loan_id: String,
        report: Box<MonthEndTotalsReport>,
    },
    #[serde(rename_all = "camelCase")]
    Error {
        loan_id: String,
        error: String,
    },
}

/// Portfolio-wide month-end totals roll-forward (#89).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MonthEndPortfolioTotalsReport {
    pub core_version: String,
    pub from: String,
    pub through: String,
    pub entered_through: String,
    pub total_loans: usize,
    pub succeeded: usize,
    pub failed: usize,
    pub principal: MonthEndBucketRollforward,
    pub interest: MonthEndBucketRollforward,
    pub fees: MonthEndBucketRollforward,
    pub items: Vec<MonthEndPortfolioItem>,
}

#[derive(Clone, Copy, Default)]
pub(super) struct MonthEndSnapshotState {
    prin_bal: i64,
    prin_paid: i64,
    prin_forgiven: i64,
    prin_refunded: i64,
    prin_corrected: i64,
    int_bal: i64,
    int_paid: i64,
    int_forgiven: i64,
    int_corrected: i64,
    fee_bal: i64,
    fee_paid: i64,
    fee_forgiven: i64,
    fee_waived: i64,
}

/// What is owed on one day, and what was given up until then. `dated_fees` are the part of `fees` that is in no bill.
#[derive(Default)]
struct MonthEndBalances {
    principal: i64,
    interest: i64,
    unused_credit: i64,
    fees: i64,
    dated_fees: i64,
    forgiven: i64,
}

/// Non-recursive O(1) helper returning the balances for a single snapshot (#370).
fn eval_month_end_balances(
    loan: &ServicingLoanInput,
    snap: Ymd,
    known_on: Ymd,
    effective_start: Ymd,
) -> Result<MonthEndBalances, String> {
    if snap < effective_start {
        return Ok(MonthEndBalances::default());
    }
    let mut cloned = loan.clone();
    cloned.snapshot_date = snap.to_iso();
    cloned.as_known_on_date = Some(known_on.to_iso());
    cloned.certify = false;
    cloned.amounts_asked.clear();
    cloned.include = Some(vec![
        ServicingReportSection::Summary,
        ServicingReportSection::FeeLedger,
    ]);
    let rep = evaluate_servicing_loan_with_opts(&cloned, true)?;
    let s = &rep.summary;
    let prin_bal = checked_add_i64(s.remaining_principal_cents, s.set_aside_cents, "monthEndPrinBal")?;
    let unused_credit = if rep.highlights.is_paid_in_full {
        0
    } else {
        s.unused_interest_credit_cents
    };
    let int_bal = checked_sub_i64(
        checked_sub_i64(
            s.accrued_interest_to_snapshot_cents,
            s.unearned_interest_paid_cents,
            "monthEndIntBal",
        )?,
        unused_credit,
        "monthEndIntBal",
    )?;
    Ok(MonthEndBalances {
        principal: prin_bal,
        interest: int_bal,
        unused_credit,
        fees: s.unpaid_fees_cents,
        dated_fees: rep
            .fee_ledger
            .iter()
            .map(|f| f.remaining_unpaid_cents)
            .fold(0i64, i64::saturating_add),
        forgiven: s.total_forgiven_cents,
    })
}

pub(super) fn eval_month_end_snapshot_state(
    loan: &ServicingLoanInput,
    snap: Ymd,
    known_on: Ymd,
    effective_start: Ymd,
) -> Result<MonthEndSnapshotState, String> {
    if snap < effective_start {
        return Ok(MonthEndSnapshotState::default());
    }
    let mut cloned = loan.clone();
    cloned.snapshot_date = snap.to_iso();
    cloned.as_known_on_date = Some(known_on.to_iso());
    cloned.include = Some(vec![
        ServicingReportSection::Summary,
        ServicingReportSection::FeeLedger,
    ]);
    let rep = evaluate_servicing_loan_with_opts(&cloned, true)?;
    let s = &rep.summary;

    // Extract cumulative forgiven principal/interest (bounded by total_forgiven_cents).
    // Given up without an amount in the input (`forgiveRemaining`, `MODIFY` with `unpaidInterest: 'FORGIVE'`):
    // evaluate O(k) non-recursively on that day without the change (#370).
    let mut forg_p = 0i64;
    let mut forg_i = 0i64;
    let mut rest_p = 0i64;
    let mut rest_i = 0i64;
    // Fees given up with `FORGIVE`, and the dated ones of them that went with the rest: the ledger shows these as waived.
    let mut forg_f = 0i64;
    let mut rest_dated_f = 0i64;
    for (idx, ch) in loan.changes.iter().enumerate() {
        let gives_up_rest = match ch {
            ServicingChange::Forgive { forgive_remaining, .. } => *forgive_remaining,
            ServicingChange::Modify { unpaid_interest, .. } => *unpaid_interest == ModifyUnpaidInterestRule::Forgive,
            _ => continue,
        };
        let Some(ed) = Ymd::parse(ch.effective_date()) else {
            continue;
        };
        if ed > snap || !event_known_on(ch.entered_date(), Some(known_on))? {
            continue;
        }
        if gives_up_rest {
            let mut exec_day = ed;
            if matches!(ch, ServicingChange::Forgive { forgive_remaining: true, .. }) {
                // ADR 0001 / #171: `forgiveRemaining: true` is deferred past forward refunds of
                // deposits dated on or before `ed`.
                for dep in &loan.deposits {
                    if !dep.active || !event_known_on(&dep.entered_date, Some(known_on))? {
                        continue;
                    }
                    let Some(dep_d) = Ymd::parse(&dep.effective_date) else {
                        continue;
                    };
                    if dep_d > ed {
                        continue;
                    }
                    let returned_by_ed = dep.returned_date.as_deref().is_some_and(|rs| {
                        event_known_on(&dep.return_entered_date, Some(known_on)).unwrap_or(false)
                            && Ymd::parse(rs).is_some_and(|rd| rd <= ed)
                    });
                    if returned_by_ed {
                        continue;
                    }
                    for rf in &dep.refunds {
                        if rf.mode == RefundMode::BackdatedReversal
                            || !event_known_on(&rf.entered_date, Some(known_on))?
                        {
                            continue;
                        }
                        if let Some(rd) = Ymd::parse(&rf.effective_date) {
                            if rd > ed && rd <= snap && rd > exec_day {
                                exec_day = rd;
                            }
                        }
                    }
                }
            }
            let mut without = loan.clone();
            let mut keep = Vec::with_capacity(without.changes.len());
            for (i, c) in without.changes.into_iter().enumerate() {
                let c_ed = Ymd::parse(c.effective_date());
                // Remove this change, any later same-day change (so a later same-day MODIFY(ADD_TO_PRINCIPAL)
                // doesn't swallow unpaid interest before MODIFY(FORGIVE) runs), and any deferred
                // forgiveRemaining in ed..=exec_day.
                let drop_same_day_later = i > idx && c_ed == Some(ed);
                let drop_deferred_forgive = matches!(
                    c,
                    ServicingChange::Forgive { forgive_remaining: true, .. }
                ) && c_ed.is_some_and(|d| d >= ed && d <= exec_day);
                if i == idx || drop_same_day_later || drop_deferred_forgive {
                    continue;
                }
                keep.push(c);
            }
            without.changes = keep;
            let owed = eval_month_end_balances(&without, exec_day, known_on, effective_start)?;
            if matches!(ch, ServicingChange::Modify { .. }) {
                // What this agreement gave up, not all that was owed: a bill that stays (`pastDueBills: 'KEEP'`)
                // keeps its interest.
                let before = owed.forgiven;
                without.changes.push(ch.clone());
                let after = eval_month_end_balances(&without, exec_day, known_on, effective_start)?.forgiven;
                rest_i = checked_add_i64(rest_i, (after - before).max(0), "monthEndForgiveInt")?;
                continue;
            }
            let (mut owed_p, mut owed_i) = (owed.principal, owed.interest);
            if owed_i < 0 && owed.unused_credit > 0 {
                // #381 Point 19: MOB unused-days credit offsets forgiven principal rather than
                // reporting negative forgiven interest (keep AMORTIZED unearned prepaid interest
                // untouched for monthEndTotals conservation, #134/#370).
                let shift = owed.unused_credit.min(-owed_i);
                owed_p = checked_add_i64(owed_p, -shift, "monthEndForgivePrin")?.max(0);
                owed_i = checked_add_i64(owed_i, shift, "monthEndForgiveInt")?;
            }
            let adj_i = if exec_day > ed {
                let budget = s
                    .total_forgiven_cents
                    .saturating_sub(rest_p)
                    .saturating_sub(rest_i)
                    .saturating_sub(forg_p)
                    .saturating_sub(forg_i)
                    .saturating_sub(forg_f)
                    .saturating_sub(owed.fees)
                    .saturating_sub(owed_p)
                    .max(0);
                owed_i.min(budget)
            } else {
                owed_i
            };
            rest_p = checked_add_i64(rest_p, owed_p, "monthEndForgivePrin")?;
            rest_i = checked_add_i64(rest_i, adj_i, "monthEndForgiveInt")?;
            forg_f = checked_add_i64(forg_f, owed.fees, "monthEndForgiveFees")?;
            rest_dated_f = checked_add_i64(rest_dated_f, owed.dated_fees, "monthEndForgiveFees")?;
        } else if let ServicingChange::Forgive { principal_cents, interest_cents, fees_cents, .. } = ch {
            forg_p = checked_add_i64(forg_p, *principal_cents, "monthEndForgivePrin")?;
            forg_i = checked_add_i64(forg_i, *interest_cents, "monthEndForgiveInt")?;
            if *fees_cents > 0 {
                // At most the fees that were open: what the total goes up by when only the fees are given up.
                let mut only_fees = loan.clone();
                let mut keep = Vec::with_capacity(only_fees.changes.len());
                for (i, c) in only_fees.changes.into_iter().enumerate() {
                    let c_ed = Ymd::parse(c.effective_date());
                    let drop_same_day_later = i > idx && c_ed == Some(ed);
                    let drop_deferred_forgive = matches!(
                        c,
                        ServicingChange::Forgive { forgive_remaining: true, .. }
                    ) && c_ed.is_some_and(|d| d == ed);
                    if i == idx || drop_same_day_later || drop_deferred_forgive {
                        continue;
                    }
                    keep.push(c);
                }
                only_fees.changes = keep;
                let without = eval_month_end_balances(&only_fees, ed, known_on, effective_start)?.forgiven;
                let mut fee_only = ch.clone();
                if let ServicingChange::Forgive { principal_cents, interest_cents, .. } = &mut fee_only {
                    *principal_cents = 0;
                    *interest_cents = 0;
                }
                only_fees.changes.push(fee_only);
                let with = eval_month_end_balances(&only_fees, ed, known_on, effective_start)?.forgiven;
                forg_f = checked_add_i64(forg_f, (with - without).max(0), "monthEndForgiveFees")?;
            }
        }
    }
    let named = s
        .total_forgiven_cents
        .saturating_sub(rest_p)
        .saturating_sub(rest_i)
        .saturating_sub(forg_f)
        .max(0);
    let total_forg_input = forg_p.saturating_add(forg_i);
    if total_forg_input > named && total_forg_input > 0 {
        let cap_p = forg_p.min(named);
        let cap_i = (named - cap_p).max(0);
        forg_p = cap_p;
        forg_i = cap_i;
    }
    forg_p = checked_add_i64(forg_p, rest_p, "monthEndForgivePrin")?;
    forg_i = checked_add_i64(forg_i, rest_i, "monthEndForgiveInt")?;

    let mut waived_fees = 0i64;
    for f in &rep.fee_ledger {
        if f.waived_date.is_some() && f.remaining_unpaid_cents == 0 {
            waived_fees = checked_add_i64(
                waived_fees,
                (f.amount_cents - f.paid_cents).max(0),
                "monthEndWaivedFees",
            )?;
        }
    }

    let mut bal_mod_sum = 0i64;
    for bm in &loan.balance_modifications {
        if let Some(ed) = Ymd::parse(&bm.effective_date) {
            if ed <= snap && event_known_on(&bm.entered_date, Some(known_on))? {
                bal_mod_sum = checked_add_i64(bal_mod_sum, bm.amount_cents, "monthEndBalMod")?;
            }
        }
    }

    Ok(MonthEndSnapshotState {
        prin_bal: checked_add_i64(s.remaining_principal_cents, s.set_aside_cents, "monthEndPrinBal")?,
        prin_paid: s.total_paid_principal_cents,
        prin_forgiven: checked_add_i64(forg_p, s.written_off_small_balance_cents, "monthEndPrinForg")?,
        prin_refunded: s.total_refunded_cents,
        prin_corrected: bal_mod_sum,
        int_bal: checked_sub_i64(
            checked_sub_i64(
                s.accrued_interest_to_snapshot_cents,
                s.unearned_interest_paid_cents,
                "monthEndIntBal",
            )?,
            if rep.highlights.is_paid_in_full
                || loan.credit_unused_days_on_payoff == UnusedDaysCredit::SameDay
            {
                0
            } else {
                s.unused_interest_credit_cents
            },
            "monthEndIntBal",
        )?,
        int_paid: s.total_paid_interest_cents,
        int_forgiven: forg_i,
        int_corrected: s.total_interest_adjustments_cents,
        fee_bal: s.unpaid_fees_cents,
        fee_paid: s.total_paid_fees_cents,
        fee_forgiven: forg_f,
        fee_waived: checked_sub_i64(waived_fees, rest_dated_f, "monthEndWaivedFees")?.max(0),
    })
}

#[allow(clippy::too_many_arguments)]
pub(super) fn diff_bucket_activity(
    bal_a: i64,
    paid_a: i64,
    forg_a: i64,
    waiv_a: i64,
    ref_a: i64,
    corr_a: i64,
    bal_b: i64,
    paid_b: i64,
    forg_b: i64,
    waiv_b: i64,
    ref_b: i64,
    corr_b: i64,
) -> Result<MonthEndBucketActivity, String> {
    let net_change_cents = checked_sub_i64(bal_b, bal_a, "monthEndNet")?;
    let paid_cents = checked_sub_i64(paid_b, paid_a, "monthEndPaid")?;
    let forgiven_cents = checked_sub_i64(forg_b, forg_a, "monthEndForg")?;
    let waived_cents = checked_sub_i64(waiv_b, waiv_a, "monthEndWaiv")?;
    let refunded_cents = checked_sub_i64(ref_b, ref_a, "monthEndRef")?;
    let corrected_cents = checked_sub_i64(corr_b, corr_a, "monthEndCorr")?;
    // Identity: net_change = charged - paid - forgiven - waived + corrected
    //        => charged    = net_change + paid + forgiven + waived - corrected
    let charged_cents = checked_sub_i64(
        checked_add_i64(
            checked_add_i64(
                checked_add_i64(net_change_cents, paid_cents, "monthEndChg")?,
                forgiven_cents,
                "monthEndChg",
            )?,
            waived_cents,
            "monthEndChg",
        )?,
        corrected_cents,
        "monthEndChg",
    )?;
    Ok(MonthEndBucketActivity {
        charged_cents,
        paid_cents,
        forgiven_cents,
        waived_cents,
        refunded_cents,
        corrected_cents,
        net_change_cents,
    })
}

/// Compute telescoping month-end accounting totals over `[from, through]`, keeping prior-period
/// corrections (`asKnownOnDate` changes dated before `from` but entered after it) strictly separate
/// from current-period activity (#89).
pub fn month_end_totals(input: &MonthEndTotalsInput) -> Result<MonthEndTotalsReport, String> {
    let from = Ymd::parse(&input.from).ok_or_else(|| format!("Invalid from date: {}", input.from))?;
    let through =
        Ymd::parse(&input.through).ok_or_else(|| format!("Invalid through date: {}", input.through))?;
    if through < from {
        return Err(format!("through ({}) must be on or after from ({})", through, from));
    }
    let entered_through = match &input.entered_through {
        Some(s) if !s.trim().is_empty() => {
            Ymd::parse(s).ok_or_else(|| format!("Invalid enteredThrough date: {}", s))?
        }
        _ => through,
    };
    let effective_start = if let Some(ref op) = input.loan.opening {
        Ymd::parse(&op.as_of).ok_or_else(|| format!("Invalid opening.asOf date: {}", op.as_of))?
    } else {
        Ymd::parse(&input.loan.start_date)
            .ok_or_else(|| format!("Invalid startDate: {}", input.loan.start_date))?
    };

    let prev_close = from.add_days(-1);
    let st_a = eval_month_end_snapshot_state(&input.loan, prev_close, prev_close, effective_start)?;
    let st_b = if !has_late_entered_event(&input.loan, prev_close, entered_through) {
        st_a
    } else {
        eval_month_end_snapshot_state(&input.loan, prev_close, entered_through, effective_start)?
    };
    let st_c = eval_month_end_snapshot_state(&input.loan, through, entered_through, effective_start)?;

    let principal = MonthEndBucketRollforward {
        opening_cents: st_a.prin_bal,
        corrections: diff_bucket_activity(
            st_a.prin_bal,
            st_a.prin_paid,
            st_a.prin_forgiven,
            0,
            st_a.prin_refunded,
            st_a.prin_corrected,
            st_b.prin_bal,
            st_b.prin_paid,
            st_b.prin_forgiven,
            0,
            st_b.prin_refunded,
            st_b.prin_corrected,
        )?,
        activity: diff_bucket_activity(
            st_b.prin_bal,
            st_b.prin_paid,
            st_b.prin_forgiven,
            0,
            st_b.prin_refunded,
            st_b.prin_corrected,
            st_c.prin_bal,
            st_c.prin_paid,
            st_c.prin_forgiven,
            0,
            st_c.prin_refunded,
            st_c.prin_corrected,
        )?,
        closing_cents: st_c.prin_bal,
    };

    let interest = MonthEndBucketRollforward {
        opening_cents: st_a.int_bal,
        corrections: diff_bucket_activity(
            st_a.int_bal,
            st_a.int_paid,
            st_a.int_forgiven,
            0,
            0,
            st_a.int_corrected,
            st_b.int_bal,
            st_b.int_paid,
            st_b.int_forgiven,
            0,
            0,
            st_b.int_corrected,
        )?,
        activity: diff_bucket_activity(
            st_b.int_bal,
            st_b.int_paid,
            st_b.int_forgiven,
            0,
            0,
            st_b.int_corrected,
            st_c.int_bal,
            st_c.int_paid,
            st_c.int_forgiven,
            0,
            0,
            st_c.int_corrected,
        )?,
        closing_cents: st_c.int_bal,
    };

    let fees = MonthEndBucketRollforward {
        opening_cents: st_a.fee_bal,
        corrections: diff_bucket_activity(
            st_a.fee_bal,
            st_a.fee_paid,
            st_a.fee_forgiven,
            st_a.fee_waived,
            0,
            0,
            st_b.fee_bal,
            st_b.fee_paid,
            st_b.fee_forgiven,
            st_b.fee_waived,
            0,
            0,
        )?,
        activity: diff_bucket_activity(
            st_b.fee_bal,
            st_b.fee_paid,
            st_b.fee_forgiven,
            st_b.fee_waived,
            0,
            0,
            st_c.fee_bal,
            st_c.fee_paid,
            st_c.fee_forgiven,
            st_c.fee_waived,
            0,
            0,
        )?,
        closing_cents: st_c.fee_bal,
    };

    Ok(MonthEndTotalsReport {
        core_version: env!("CARGO_PKG_VERSION").to_string(),
        loan_id: input.loan.id.clone(),
        from: from.to_iso(),
        through: through.to_iso(),
        entered_through: entered_through.to_iso(),
        principal,
        interest,
        fees,
    })
}

/// Compute portfolio-wide month-end accounting totals across a batch of loans without aborting on bad records (#89, #103).
pub fn month_end_portfolio_totals(
    input: &MonthEndPortfolioTotalsInput,
) -> Result<MonthEndPortfolioTotalsReport, String> {
    let from = Ymd::parse(&input.from).ok_or_else(|| format!("Invalid from date: {}", input.from))?;
    let through =
        Ymd::parse(&input.through).ok_or_else(|| format!("Invalid through date: {}", input.through))?;
    if through < from {
        return Err(format!("through ({}) must be on or after from ({})", through, from));
    }
    let entered_through = match &input.entered_through {
        Some(s) if !s.trim().is_empty() => {
            Ymd::parse(s).ok_or_else(|| format!("Invalid enteredThrough date: {}", s))?
        }
        _ => through,
    };

    let mut items = Vec::with_capacity(input.loans.len());
    let mut succeeded = 0usize;
    let mut failed = 0usize;
    let mut principal = MonthEndBucketRollforward::default();
    let mut interest = MonthEndBucketRollforward::default();
    let mut fees = MonthEndBucketRollforward::default();

    for (idx, val) in input.loans.iter().enumerate() {
        let fallback_id = val
            .get("id")
            .and_then(|v| v.as_str())
            .filter(|s| !s.is_empty())
            .map(|s| s.to_string())
            .unwrap_or_else(|| format!("loans[{}]", idx));
        match diagnose_json_value_error::<ServicingLoanInput>(val, &format!("{} (index {})", fallback_id, idx)) {
            Ok(loan) => {
                let lid = if loan.id.is_empty() { fallback_id.clone() } else { loan.id.clone() };
                let req = MonthEndTotalsInput {
                    loan,
                    from: from.to_iso(),
                    through: through.to_iso(),
                    entered_through: Some(entered_through.to_iso()),
                };
                match month_end_totals(&req) {
                    Ok(rep) => {
                        principal.add_assign(&rep.principal)?;
                        interest.add_assign(&rep.interest)?;
                        fees.add_assign(&rep.fees)?;
                        succeeded += 1;
                        items.push(MonthEndPortfolioItem::Ok {
                            loan_id: lid,
                            report: Box::new(rep),
                        });
                    }
                    Err(e) => {
                        failed += 1;
                        items.push(MonthEndPortfolioItem::Error {
                            loan_id: lid,
                            error: e,
                        });
                    }
                }
            }
            Err(detail) => {
                failed += 1;
                items.push(MonthEndPortfolioItem::Error {
                    loan_id: fallback_id,
                    error: detail,
                });
            }
        }
    }

    Ok(MonthEndPortfolioTotalsReport {
        core_version: env!("CARGO_PKG_VERSION").to_string(),
        from: from.to_iso(),
        through: through.to_iso(),
        entered_through: entered_through.to_iso(),
        total_loans: input.loans.len(),
        succeeded,
        failed,
        principal,
        interest,
        fees,
        items,
    })
}

// ==================== ISSUE #94: PARTICIPATION / OWNER PAYMENT SPLITTING ====================

/// Ownership slice over an optional `[from, until]` date window (shares on any payment date must sum to 10,000 bps = 100%) (#94).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OwnerShareSpec {
    pub id: String,
    pub share_bps: i64,
    #[serde(default)]
    pub from: Option<String>,
    #[serde(default)]
    pub until: Option<String>,
}

/// Optional explicit cash-flow item for `split_between_owners` (used when splitting returned/reversed cash flows directly, #94).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct OwnerSplitCashFlow {
    pub deposit_id: String,
    pub effective_date: String,
    pub fees_cents: i64,
    pub interest_cents: i64,
    pub principal_cents: i64,
    #[serde(default)]
    pub principal_before_cents: Option<i64>,
    #[serde(default)]
    pub days_in_period: Option<i64>,
}

/// Recipient of payment fees in `split_between_owners` (#121).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "SCREAMING_SNAKE_CASE")]
pub enum OwnerSplitFeesRecipient {
    #[default]
    Owners,
    Servicer,
}

/// Input for `split_between_owners` (#94, #121).
#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SplitBetweenOwnersInput {
    #[serde(default)]
    pub report: Option<ServicingEvaluationReport>,
    /// Optional explicit payment/reversal rows (if omitted, extracted from `report.depositTraces`).
    #[serde(default)]
    pub payments: Vec<OwnerSplitCashFlow>,
    pub owners: Vec<OwnerShareSpec>,
    /// Optional annual servicing fee strip in basis points (e.g. `100` = 1% annual on balance, deducted from interest before splitting).
    #[serde(default)]
    pub servicing_fee_annual_bps: Option<i64>,
    /// Optional annual servicing fee strip in percent (e.g. `1.0` = 1% annual on balance).
    #[serde(default)]
    pub servicing_fee_annual_pct: Option<f64>,
    /// Optional day-count base for servicing fee strip (default `365`, or derived from `servicingFeeConvention`).
    #[serde(default)]
    pub servicing_fee_year_days: Option<u32>,
    /// Optional day-count convention for servicing fee strip accrual (e.g. `THIRTY_360` for 1/12 monthly strip, #121).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub servicing_fee_convention: Option<DayCountConvention>,
    /// Who receives payment fees (`OWNERS` default, or `SERVICER`, #121).
    #[serde(default)]
    pub late_fees_to: OwnerSplitFeesRecipient,
    /// Rounding mode for cumulative share allocation (default `ROUND_HALF_UP`).
    #[serde(default)]
    pub rounding_mode: Option<RoundingMode>,
}

/// One owner's exact cent share of one payment (#94).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnerPaymentShare {
    pub owner_id: String,
    pub share_bps: i64,
    pub fees_cents: i64,
    pub interest_cents: i64,
    pub principal_cents: i64,
    pub total_cents: i64,
}

/// Split result for one payment row (#94).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnerSplitPaymentRow {
    pub deposit_id: String,
    pub effective_date: String,
    pub fees_cents: i64,
    pub servicer_fees_cents: i64,
    pub gross_interest_cents: i64,
    pub servicing_fee_cents: i64,
    pub net_interest_cents: i64,
    pub principal_cents: i64,
    pub shares: Vec<OwnerPaymentShare>,
}

/// Lifetime totals for one owner across all payments (#94).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct OwnerTotalSummary {
    pub owner_id: String,
    pub fees_cents: i64,
    pub interest_cents: i64,
    pub principal_cents: i64,
    pub total_cents: i64,
}

/// Full report returned by `split_between_owners` (#94).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SplitBetweenOwnersReport {
    pub core_version: String,
    pub loan_id: String,
    pub total_servicing_fee_cents: i64,
    pub total_servicer_fees_cents: i64,
    pub payments: Vec<OwnerSplitPaymentRow>,
    pub owner_totals: Vec<OwnerTotalSummary>,
}

/// Split every payment's fees, interest (net of optional servicing strip), and principal across
/// participating owners using exact cumulative running-total allocation so parts ALWAYS sum to the
/// payment and no owner ever drifts more than 1 cent from their exact cumulative share (#94).
pub fn split_between_owners(
    input: &SplitBetweenOwnersInput,
) -> Result<SplitBetweenOwnersReport, String> {
    if input.owners.is_empty() {
        return Err("owners must contain at least one owner".into());
    }
    let rm = input.rounding_mode.unwrap_or(RoundingMode::RoundHalfUp);
    let strip_m: i64 = if let Some(pct) = input.servicing_fee_annual_pct {
        if !pct.is_finite() || !(0.0..=100.0).contains(&pct) {
            return Err("servicingFeeAnnualPct must be finite and within 0..=100".into());
        }
        (pct * 10_000.0).round() as i64
    } else if let Some(bps) = input.servicing_fee_annual_bps {
        if !(0..=10_000).contains(&bps) {
            return Err("servicingFeeAnnualBps must be within 0..=10000".into());
        }
        bps * 100
    } else {
        0
    };
    let strip_year_days = input.servicing_fee_year_days.unwrap_or(365) as i128;
    if strip_year_days == 0 {
        return Err("servicingFeeYearDays must be positive".into());
    }

    struct ParsedOwner<'a> {
        id: &'a str,
        share_bps: i64,
        from: Option<Ymd>,
        until: Option<Ymd>,
    }
    let mut parsed_owners = Vec::with_capacity(input.owners.len());
    let mut all_owner_ids: Vec<String> = Vec::new();
    for o in &input.owners {
        if o.id.trim().is_empty() {
            return Err("Owner id must not be empty".into());
        }
        if !(0..=10_000).contains(&o.share_bps) {
            return Err(format!("Owner {} shareBps ({}) must be in 0..=10000", o.id, o.share_bps));
        }
        let from = match &o.from {
            Some(s) if !s.trim().is_empty() => {
                Some(Ymd::parse(s).ok_or_else(|| format!("Invalid owner {} from date: {}", o.id, s))?)
            }
            _ => None,
        };
        let until = match &o.until {
            Some(s) if !s.trim().is_empty() => {
                Some(Ymd::parse(s).ok_or_else(|| format!("Invalid owner {} until date: {}", o.id, s))?)
            }
            _ => None,
        };
        if let (Some(f), Some(u)) = (from, until) {
            if u < f {
                return Err(format!("Owner {} until ({}) precedes from ({})", o.id, u, f));
            }
        }
        if !all_owner_ids.iter().any(|x| x == &o.id) {
            all_owner_ids.push(o.id.clone());
        }
        parsed_owners.push(ParsedOwner {
            id: o.id.as_str(),
            share_bps: o.share_bps,
            from,
            until,
        });
    }

    // Build cash-flow list from explicit `payments` or `report.depositTraces`
    let (loan_id, first_period_start, rows_in): (String, Option<Ymd>, Vec<OwnerSplitCashFlow>) =
        if !input.payments.is_empty() {
            let lid = input
                .report
                .as_ref()
                .map(|r| r.loan_id.clone())
                .unwrap_or_else(|| "split".into());
            let ps = input
                .report
                .as_ref()
                .and_then(|r| r.bills.first())
                .and_then(|b| Ymd::parse(&b.period_start));
            (lid, ps, input.payments.clone())
        } else if let Some(ref rep) = input.report {
            let ps = rep.bills.first().and_then(|b| Ymd::parse(&b.period_start));
            let extracted = rep
                .deposit_traces
                .iter()
                .filter(|t| t.active && t.applied_as_of_snapshot)
                .map(|t| OwnerSplitCashFlow {
                    deposit_id: t.deposit_id.clone(),
                    effective_date: t.effective_date.clone(),
                    fees_cents: t.allocated_fees_cents,
                    interest_cents: t.allocated_interest_cents,
                    principal_cents: t.allocated_principal_cents,
                    principal_before_cents: Some(t.loan_principal_before_cents),
                    days_in_period: None,
                })
                .collect();
            (rep.loan_id.clone(), ps, extracted)
        } else {
            return Err("splitBetweenOwners requires either report or payments".into());
        };

    // Cumulative state per tranche key (active owner-id + share_bps slice) so mid-loan sales reset cleanly
    #[derive(Default)]
    struct TrancheCum {
        total_fees: i64,
        total_int: i64,
        total_prin: i64,
        owner_fees: Vec<i64>,
        owner_int: Vec<i64>,
        owner_prin: Vec<i64>,
    }
    let mut active_key: Vec<(String, i64)> = Vec::new();
    let mut tranche = TrancheCum::default();
    let mut lifetime: HashMap<String, (i64, i64, i64)> = HashMap::new();
    let mut prev_eff_opt: Option<Ymd> = first_period_start;
    // Balance x days that no servicing fee has been charged for yet (#121).
    let mut open_cent_days = 0i128;
    // What each payment was charged, so a returned payment gives back exactly that (#121).
    let mut charged: HashMap<String, (i128, i64)> = HashMap::new();
    let mut total_servicing_fee_cents = 0i64;
    let mut total_servicer_fees_cents = 0i64;
    let mut out_rows = Vec::with_capacity(rows_in.len());

    let allocate_bucket = |cum_total: &mut i64,
                           prev_owners: &mut [i64],
                           delta_amt: i64,
                           shares: &[(&str, i64)]|
     -> Result<Vec<i64>, String> {
        *cum_total = checked_add_i64(*cum_total, delta_amt, "ownerSplitCumTotal")?;
        let mut used = 0i64;
        let mut bps_sum = 0i64;
        let mut deltas = Vec::with_capacity(shares.len());
        for (k, &(_, bps)) in shares.iter().enumerate() {
            bps_sum += bps;
            let up_to = i128_to_i64_checked(
                round_rational((*cum_total as i128).saturating_mul(bps_sum as i128), 10_000, rm),
                "ownerSplitUpTo",
            )?;
            let mine_cum = up_to - used;
            used = up_to;
            let d = mine_cum - prev_owners[k];
            prev_owners[k] = mine_cum;
            deltas.push(d);
        }
        Ok(deltas)
    };

    for cf in &rows_in {
        let eff = Ymd::parse(&cf.effective_date)
            .ok_or_else(|| format!("Invalid effectiveDate on {}: {}", cf.deposit_id, cf.effective_date))?;
        let mut active: Vec<(&str, i64)> = Vec::new();
        let mut seen_on_date: HashSet<&str> = HashSet::new();
        let mut sum_bps = 0i64;
        for o in &parsed_owners {
            let after_from = o.from.is_none_or(|f| eff >= f);
            let before_until = o.until.is_none_or(|u| eff <= u);
            if after_from && before_until {
                if !seen_on_date.insert(o.id) {
                    return Err(format!("Duplicate active owner {} on {}", o.id, eff));
                }
                sum_bps += o.share_bps;
                active.push((o.id, o.share_bps));
            }
        }
        if active.is_empty() || sum_bps != 10_000 {
            return Err(format!(
                "Active owner shares on {} must sum to 10000 bps (100%), got {} bps",
                eff, sum_bps
            ));
        }

        let new_key: Vec<(String, i64)> = active.iter().map(|&(id, b)| (id.to_string(), b)).collect();
        if new_key != active_key {
            active_key = new_key;
            tranche = TrancheCum {
                total_fees: 0,
                total_int: 0,
                total_prin: 0,
                owner_fees: vec![0; active.len()],
                owner_int: vec![0; active.len()],
                owner_prin: vec![0; active.len()],
            };
        }

        // Optional servicing strip kept out of interest (#121: carry uncharged balance-days and reverse exact prior fee)
        let balance = cf.principal_before_cents.map_or(0, |pb| pb.abs() as i128);
        let (since_prev, eff_year_days): (i64, i128) = match input.servicing_fee_convention {
            Some(conv) => {
                let d = prev_eff_opt
                    .map(|p| days_between_convention(p, eff, conv).max(0))
                    .unwrap_or(30);
                let yd = input
                    .servicing_fee_year_days
                    .map(|y| y as i128)
                    .unwrap_or_else(|| match conv {
                        DayCountConvention::Actual365 => 365,
                        DayCountConvention::ActualActual | DayCountConvention::ThirtyActual => {
                            days_in_year(eff.year) as i128
                        }
                        _ => 360,
                    });
                (d, yd)
            }
            None => (
                prev_eff_opt
                    .map(|p| p.days_between(eff).max(0))
                    .unwrap_or(30),
                strip_year_days,
            ),
        };
        let fee_den = eff_year_days.saturating_mul(1_000_000);
        let reversed = if cf.interest_cents < 0 {
            charged.remove(&cf.deposit_id)
        } else {
            None
        };
        let servicing_fee_cents = if let Some((cent_days, fee)) = reversed {
            open_cent_days = open_cent_days
                .saturating_add(cent_days)
                .saturating_add(balance.saturating_mul(since_prev.max(0) as i128));
            -fee
        } else {
            let days = cf.days_in_period.unwrap_or(since_prev).max(0) as i128;
            open_cent_days = open_cent_days.saturating_add(balance.saturating_mul(days));
            if strip_m > 0 && cf.interest_cents != 0 {
                let sign = if cf.interest_cents < 0 { -1i128 } else { 1i128 };
                let num = open_cent_days
                    .saturating_mul(strip_m as i128)
                    .saturating_mul(sign);
                let raw_strip = i128_to_i64_checked(
                    round_rational(num, fee_den, rm),
                    "servicingFeeStrip",
                )?;
                let fee = if cf.interest_cents > 0 {
                    raw_strip.clamp(0, cf.interest_cents)
                } else {
                    raw_strip.clamp(cf.interest_cents, 0)
                };
                // What this payment's interest didn't cover waits for the next payment.
                let used = if fee == raw_strip {
                    open_cent_days
                } else {
                    (fee.unsigned_abs() as i128).saturating_mul(fee_den) / (strip_m as i128)
                };
                open_cent_days = open_cent_days.saturating_sub(used);
                if cf.interest_cents > 0 {
                    charged.insert(cf.deposit_id.clone(), (used, fee));
                }
                fee
            } else {
                0
            }
        };
        total_servicing_fee_cents =
            checked_add_i64(total_servicing_fee_cents, servicing_fee_cents, "totalServicingFee")?;
        let net_interest_cents =
            checked_sub_i64(cf.interest_cents, servicing_fee_cents, "netInterestForOwners")?;

        let (servicer_fees_cents, owner_fees_to_split) =
            if input.late_fees_to == OwnerSplitFeesRecipient::Servicer {
                total_servicer_fees_cents =
                    checked_add_i64(total_servicer_fees_cents, cf.fees_cents, "totalServicerFees")?;
                (cf.fees_cents, 0)
            } else {
                (0, cf.fees_cents)
            };

        let fee_deltas = allocate_bucket(&mut tranche.total_fees, &mut tranche.owner_fees, owner_fees_to_split, &active)?;
        let int_deltas = allocate_bucket(&mut tranche.total_int, &mut tranche.owner_int, net_interest_cents, &active)?;
        let prin_deltas = allocate_bucket(&mut tranche.total_prin, &mut tranche.owner_prin, cf.principal_cents, &active)?;

        let mut shares = Vec::with_capacity(active.len());
        for (k, &(oid, bps)) in active.iter().enumerate() {
            let tot = fee_deltas[k] + int_deltas[k] + prin_deltas[k];
            let entry = lifetime.entry(oid.to_string()).or_insert((0, 0, 0));
            entry.0 = checked_add_i64(entry.0, fee_deltas[k], "ownerTotFees")?;
            entry.1 = checked_add_i64(entry.1, int_deltas[k], "ownerTotInt")?;
            entry.2 = checked_add_i64(entry.2, prin_deltas[k], "ownerTotPrin")?;
            shares.push(OwnerPaymentShare {
                owner_id: oid.to_string(),
                share_bps: bps,
                fees_cents: fee_deltas[k],
                interest_cents: int_deltas[k],
                principal_cents: prin_deltas[k],
                total_cents: tot,
            });
        }

        out_rows.push(OwnerSplitPaymentRow {
            deposit_id: cf.deposit_id.clone(),
            effective_date: cf.effective_date.clone(),
            fees_cents: cf.fees_cents,
            servicer_fees_cents,
            gross_interest_cents: cf.interest_cents,
            servicing_fee_cents,
            net_interest_cents,
            principal_cents: cf.principal_cents,
            shares,
        });
        prev_eff_opt = Some(eff);
    }

    let owner_totals = all_owner_ids
        .into_iter()
        .map(|oid| {
            let (f, i, p) = lifetime.get(&oid).copied().unwrap_or((0, 0, 0));
            OwnerTotalSummary {
                owner_id: oid,
                fees_cents: f,
                interest_cents: i,
                principal_cents: p,
                total_cents: f + i + p,
            }
        })
        .collect();

    Ok(SplitBetweenOwnersReport {
        core_version: env!("CARGO_PKG_VERSION").to_string(),
        loan_id,
        total_servicing_fee_cents,
        total_servicer_fees_cents,
        payments: out_rows,
        owner_totals,
    })
}

// ==================== ISSUE #99 (NICE-TO-HAVE): AFFORDABLE HARDSHIP MODIFICATION SOLVER ====================

/// Input for `find_modification_terms` (#99): lower rate first, then add payments, then set aside principal
/// until the borrower's target affordable payment is reached (within the configured policy limits).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FindModificationTermsInput {
    pub loan: ServicingLoanInput,
    pub effective_date: String,
    pub first_due_date: String,
    pub target_payment_cents: i64,
    #[serde(default)]
    pub min_annual_rate_pct: Option<f64>,
    #[serde(default)]
    pub max_added_payments: Option<u32>,
    #[serde(default)]
    pub max_total_payments: Option<u32>,
    #[serde(default)]
    pub max_set_aside_cents: Option<i64>,
    #[serde(default)]
    pub unpaid_interest: ModifyUnpaidInterestRule,
    #[serde(default)]
    pub past_due_bills: ModifyPastDueBillsRule,
    /// Optional rate granularity in basis points (default `1` = 0.01%).
    #[serde(default)]
    pub rate_step_bps: Option<i64>,
}

/// Recommended modification terms returned by `find_modification_terms` (#99).
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FindModificationTermsReport {
    pub core_version: String,
    pub loan_id: String,
    pub reached_target: bool,
    pub target_payment_cents: i64,
    pub achieved_payment_cents: i64,
    pub annual_rate_pct: f64,
    pub payments: u32,
    pub new_principal_cents: i64,
    pub set_aside_cents: i64,
    pub last_due_date: String,
    pub last_payment_cents: i64,
    pub total_remaining_interest_cents: i64,
    /// Ready-to-apply `MODIFY` change that produces these exact terms in `evaluateServicingLoan`.
    pub proposed_change: ServicingChange,
}

/// Solve hardship modification terms from an affordable `targetPaymentCents` using standard waterfall
/// ordering: (1) lower rate down to `minAnnualRatePct`, (2) extend term up to `maxAddedPayments` /
/// `maxTotalPayments`, (3) set principal aside up to `maxSetAsideCents` (#99).
pub fn find_modification_terms(
    input: &FindModificationTermsInput,
) -> Result<FindModificationTermsReport, String> {
    let eff = Ymd::parse(&input.effective_date)
        .ok_or_else(|| format!("Invalid effectiveDate: {}", input.effective_date))?;
    let first_due = Ymd::parse(&input.first_due_date)
        .ok_or_else(|| format!("Invalid firstDueDate: {}", input.first_due_date))?;
    if first_due <= eff {
        return Err(format!(
            "firstDueDate ({}) must be after effectiveDate ({})",
            first_due, eff
        ));
    }
    if !(1..=MAX_MONETARY_CENTS).contains(&input.target_payment_cents) {
        return Err("targetPaymentCents must be positive and within bounds".into());
    }
    let step_bps = input.rate_step_bps.unwrap_or(1);
    if !(1..=1000).contains(&step_bps) {
        return Err("rateStepBps must be in 1..=1000".into());
    }
    let step_m = step_bps * 100;

    // Evaluate loan as of effective_date to get exact current balance, unpaid interest, rate, and remaining count
    let mut probe = input.loan.clone();
    probe.snapshot_date = eff.to_iso();
    probe.include = Some(vec![
        ServicingReportSection::Summary,
        ServicingReportSection::ClosingSnapshot,
        ServicingReportSection::Bills,
    ]);
    let base_rep = evaluate_servicing_loan_with_opts(&probe, true)?;
    let cur_prin = base_rep.summary.remaining_principal_cents;
    let cur_unpaid_int = base_rep.summary.accrued_interest_to_snapshot_cents;
    let mod_base_prin = match input.unpaid_interest {
        ModifyUnpaidInterestRule::AddToPrincipal => {
            checked_add_i64(cur_prin, cur_unpaid_int, "findModBasePrin")?
        }
        ModifyUnpaidInterestRule::Keep | ModifyUnpaidInterestRule::Forgive => cur_prin,
    };
    if mod_base_prin <= 0 {
        return Err("Loan has no positive principal remaining on effectiveDate".into());
    }
    let cur_rate_pct = base_rep
        .closing_snapshot
        .current_annual_rate_pct
        .unwrap_or_else(|| {
            input
                .loan
                .annual_rate_pct
                .unwrap_or((input.loan.annual_rate_bps as f64) / 100.0)
        });
    let cur_rate_m = (cur_rate_pct * 10_000.0).round() as i64;
    let min_rate_m = match input.min_annual_rate_pct {
        Some(p) => {
            if !p.is_finite() || !(0.0..=1000.0).contains(&p) {
                return Err("minAnnualRatePct must be finite and within 0..=1000".into());
            }
            ((p * 10_000.0).round() as i64).min(cur_rate_m)
        }
        None => cur_rate_m,
    };

    let freq = input.loan.payment_frequency;
    let max_freq = freq.max_payments();
    let base_n = base_rep.closing_snapshot.payments_left.max(1);
    let mut max_n = base_n.saturating_add(input.max_added_payments.unwrap_or(0));
    if let Some(cap) = input.max_total_payments {
        max_n = max_n.min(cap.max(base_n));
    }
    max_n = max_n.min(max_freq);
    let max_sa = input
        .max_set_aside_cents
        .unwrap_or(0)
        .clamp(0, (mod_base_prin - 1).max(0));

    let make_change = |sa: i64, rate_m: i64, n: u32| ServicingChange::Modify {
        id: "MOD_PROPOSED".into(),
        effective_date: eff.to_iso(),
        entered_date: None,
        first_due_date: first_due.to_iso(),
        annual_rate_bps: None,
        annual_rate_pct: Some((rate_m as f64) / 10_000.0),
        payments: Some(n),
        payment_cents: None,
        unpaid_interest: input.unpaid_interest,
        past_due_bills: input.past_due_bills,
        set_aside_cents: if sa > 0 { Some(sa) } else { None },
        ignore_floor: false,
        ignore_cap: false,
        reason: String::new(),
    };
    // Evaluate every candidate through the real MODIFY engine so search and agreement can never diverge (#120).
    let terms = |sa: i64, rate_m: i64, n: u32| -> Result<ServicingModificationRecord, String> {
        let mut cand = input.loan.clone();
        cand.snapshot_date = eff.to_iso();
        cand.changes.push(make_change(sa, rate_m, n));
        cand.include = Some(vec![ServicingReportSection::Modifications]);
        evaluate_servicing_loan_with_opts(&cand, true)?
            .modifications
            .last()
            .cloned()
            .ok_or_else(|| "Failed to evaluate proposed MODIFY agreement".to_string())
    };
    let calc_pmt = |sa: i64, rate_m: i64, n: u32| -> Result<i64, String> {
        Ok(terms(sa, rate_m, n)?.payment_cents)
    };

    let target = input.target_payment_cents;
    let mut chosen_rate_m = cur_rate_m;
    let mut chosen_n = base_n;
    let mut chosen_sa = 0i64;
    let mut reached = calc_pmt(0, chosen_rate_m, chosen_n)? <= target;

    // Step 1: Lower rate down to min_rate_m (choose highest rate that still hits target)
    if !reached && min_rate_m < cur_rate_m {
        if calc_pmt(0, min_rate_m, chosen_n)? <= target {
            let total_steps = ((cur_rate_m - min_rate_m) / step_m).max(1);
            let mut lo = 0i64;
            let mut hi = total_steps;
            let mut best = min_rate_m;
            while lo <= hi {
                let mid = lo + (hi - lo) / 2;
                let cand_r = (min_rate_m + mid * step_m).min(cur_rate_m);
                if calc_pmt(0, cand_r, chosen_n)? <= target {
                    best = cand_r;
                    lo = mid + 1;
                } else {
                    hi = mid - 1;
                }
            }
            chosen_rate_m = best;
            reached = true;
        } else {
            chosen_rate_m = min_rate_m;
        }
    }

    // Step 2: Add payments up to max_n (choose smallest n that hits target)
    if !reached && max_n > base_n {
        if calc_pmt(0, chosen_rate_m, max_n)? <= target {
            let mut lo = base_n;
            let mut hi = max_n;
            let mut best = max_n;
            while lo <= hi {
                let mid = lo + (hi - lo) / 2;
                if calc_pmt(0, chosen_rate_m, mid)? <= target {
                    best = mid;
                    hi = mid.saturating_sub(1);
                    if mid == 0 {
                        break;
                    }
                } else {
                    lo = mid + 1;
                }
            }
            chosen_n = best;
            reached = true;
        } else {
            chosen_n = max_n;
        }
    }

    // Step 3: Set principal aside up to max_sa (choose smallest set-aside that hits target)
    if !reached && max_sa > 0 {
        if calc_pmt(max_sa, chosen_rate_m, chosen_n)? <= target {
            let mut lo = 0i64;
            let mut hi = max_sa;
            let mut best = max_sa;
            while lo <= hi {
                let mid = lo + (hi - lo) / 2;
                if calc_pmt(mid, chosen_rate_m, chosen_n)? <= target {
                    best = mid;
                    hi = mid - 1;
                } else {
                    lo = mid + 1;
                }
            }
            chosen_sa = best;
            reached = true;
        } else {
            chosen_sa = max_sa;
        }
    }

    let proposed_change = make_change(chosen_sa, chosen_rate_m, chosen_n);
    let rec = terms(chosen_sa, chosen_rate_m, chosen_n)?;

    Ok(FindModificationTermsReport {
        core_version: env!("CARGO_PKG_VERSION").to_string(),
        loan_id: input.loan.id.clone(),
        reached_target: reached && rec.payment_cents <= target,
        target_payment_cents: target,
        achieved_payment_cents: rec.payment_cents,
        annual_rate_pct: rec.annual_rate_pct,
        payments: rec.payments,
        new_principal_cents: rec.new_principal_cents,
        set_aside_cents: rec.set_aside_cents,
        last_due_date: rec.last_due_date.clone(),
        last_payment_cents: rec.last_payment_cents,
        total_remaining_interest_cents: rec.total_remaining_interest_cents,
        proposed_change,
    })
}
