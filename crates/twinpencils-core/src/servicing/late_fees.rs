use super::helpers::DatedFeeState;
use super::engine::{evaluate_servicing_loan_inner, evaluate_servicing_loan_with_opts};
use super::helpers::{
    bill_delinquency_limit_cents, bill_pct_rule_base, event_known_on, non_slice_credits_for,
    status_remaining_of, BillGapCreditRecord,
};
use super::refunds_and_reopen::{put_closing_payments_on_bills, split_bill_lines_like_payments, sync_bill_payment_slices_to_totals};
use super::post_loop::{build_markdown_explanation, wants_report_section};
use super::rate_timeline::EffectiveRateTimeline;
use super::types::*;
use crate::dsi::AccrualStretchLine;
use crate::tila::TilaDisclosure;
use std::collections::HashSet;
use crate::date::Ymd;
use crate::rounding::{round_rational, RoundingMode};
use crate::{checked_add_i64, i128_to_i64_checked};

pub(super) struct LateFeeCutoffItem {
    pub(super) bill_idx: usize,
    pub(super) bill_no: u32,
    pub(super) due_ymd: Ymd,
    pub(super) last_grace: Ymd,
    pub(super) fee_date: Ymd,
    pub(super) charged_fee_cents: i64,
    pub(super) bill_total_due: i64,
    pub(super) unpaid_after_grace: i64,
    pub(super) expected_fee_cents: i64,
    pub(super) needs_exact_probe: bool,
}

pub(super) struct LateFeeCutoffHook<'a> {
    pub(super) items: Vec<LateFeeCutoffItem>,
    pub(super) next_idx: usize,
    pub(super) rule: &'a ServicingLateFeeRule,
    pub(super) rounding_mode: RoundingMode,
    pub(super) delinquency_threshold_cents: i64,
    pub(super) delinquency_threshold_pct_bps: Option<i64>,
    pub(super) opening: Option<&'a ServicingOpeningState>,
    pub(super) auto_added_fees: Vec<ServicingDatedFee>,
}

pub(super) fn calc_late_fee_amount(
    rule: &ServicingLateFeeRule,
    unpaid_after_grace: i64,
    bill_total_due: i64,
    rounding_mode: RoundingMode,
) -> Result<i64, String> {
    if unpaid_after_grace <= 0 {
        return Ok(0);
    }
    let calc = &rule.calculation;
    let raw = match calc.mode {
        LateFeeCalcMode::FlatCents => calc.flat_cents.unwrap_or(0).max(0),
        LateFeeCalcMode::PercentOfUnpaid => {
            let rm = if let Some(pct) = calc.rate_pct {
                (pct * 10_000.0).round() as i64
            } else {
                calc.rate_bps.unwrap_or(0).saturating_mul(100)
            };
            i128_to_i64_checked(
                round_rational(
                    (unpaid_after_grace as i128).saturating_mul(rm as i128),
                    1_000_000i128,
                    rounding_mode,
                ),
                "lateFeeCalc",
            )?
            .max(0)
        }
        LateFeeCalcMode::PercentOfInstallment => {
            let rm = if let Some(pct) = calc.rate_pct {
                (pct * 10_000.0).round() as i64
            } else {
                calc.rate_bps.unwrap_or(0).saturating_mul(100)
            };
            i128_to_i64_checked(
                round_rational(
                    (bill_total_due as i128).saturating_mul(rm as i128),
                    1_000_000i128,
                    rounding_mode,
                ),
                "lateFeeCalc",
            )?
            .max(0)
        }
    };
    let mut amt = raw;
    if let Some(min_c) = calc.min_cents {
        amt = amt.max(min_c.max(0));
    }
    if let Some(max_c) = calc.max_cents {
        amt = amt.min(max_c.max(0));
    }
    Ok(amt)
}

pub(super) fn flush_late_fee_cutoffs(
    up_to: Option<Ymd>,
    hook: &mut LateFeeCutoffHook<'_>,
    bills: &[ServicingBill],
    bill_dates: &[(Ymd, Ymd)],
    live_principal: i64,
    dated_fees: &mut Vec<DatedFeeState>,
    is_amort: bool,
) -> Result<(), String> {
    while hook.next_idx < hook.items.len() {
        let last_grace = hook.items[hook.next_idx].last_grace;
        if let Some(eff) = up_to {
            if last_grace >= eff {
                break;
            }
        }
        let item = &mut hook.items[hook.next_idx];
        hook.next_idx += 1;
        let rem_on_grace = bills
            .get(item.bill_idx)
            .map_or(0, |b| b.remaining_due_cents);
        let bill_base_for_limit = if hook.delinquency_threshold_pct_bps.is_some() {
            bills
                .get(item.bill_idx)
                .map_or(item.bill_total_due, |b| bill_pct_rule_base(b, hook.opening).max(item.bill_total_due))
        } else {
            item.bill_total_due
        };
        let delinq_limit = bill_delinquency_limit_cents(
            hook.delinquency_threshold_cents,
            hook.delinquency_threshold_pct_bps,
            bill_base_for_limit,
        );
        let has_later_nz = bills
            .get(item.bill_idx + 1..)
            .is_some_and(|tail| tail.iter().any(|b| b.total_due_cents > 0));
        if has_later_nz
            && rem_on_grace.min(status_remaining_of(
                bills,
                item.bill_idx,
                hook.delinquency_threshold_pct_bps,
                hook.opening,
                0,
                None,
            )) <= delinq_limit
        {
            item.unpaid_after_grace = 0;
            item.expected_fee_cents = 0;
            item.needs_exact_probe = false;
            continue;
        }
        let due_end = bill_dates.partition_point(|&(_, d)| d <= last_grace);
        let due_rem_sum: i64 = bills[..due_end]
            .iter()
            .map(|b| b.remaining_due_cents)
            .fold(0i64, |acc, v| acc.saturating_add(v));
        let amort_ok = !is_amort
            || bills[due_end..]
                .iter()
                .all(|b| b.paid_interest_cents == 0);
        if live_principal > due_rem_sum && has_later_nz && amort_ok {
            item.unpaid_after_grace = rem_on_grace;
            // What the bill asks for today. A later payment can leave less owed than that, and the report then shows a smaller bill.
            let asked = bills.get(item.bill_idx).map_or(item.bill_total_due, |b| b.total_due_cents);
            item.expected_fee_cents = calc_late_fee_amount(
                hook.rule,
                rem_on_grace,
                asked,
                hook.rounding_mode,
            )?;
            item.needs_exact_probe = false;
            if hook.rule.apply_to_loan
                && item.expected_fee_cents > 0
                && item.charged_fee_cents == 0
            {
                hook.auto_added_fees.push(ServicingDatedFee {
                    id: format!("AUTO_LATE_{}", item.due_ymd.to_iso()),
                    effective_date: item.fee_date.to_iso(),
                    entered_date: None,
                    kind: DatedFeeKind::Late,
                    amount_cents: item.expected_fee_cents,
                    waived_date: None,
                    waive_entered_date: None,
                    label: format!("Auto-assessed late fee for bill due {}", item.due_ymd.to_iso()),
                    bill_due_date: Some(item.due_ymd.to_iso()),
                });
                if !hook.rule.anti_pyramiding {
                    let pos = dated_fees.partition_point(|df| df.effective_date <= item.fee_date);
                    dated_fees.insert(
                        pos,
                        DatedFeeState {
                            id: format!("AUTO_LATE_{}", item.due_ymd.to_iso()),
                            effective_date: item.fee_date,
                            amount_cents: item.expected_fee_cents,
                            kind: DatedFeeKind::Late,
                            waived_date: None,
                            bill_due_date: Some(item.due_ymd),
                            paid_cents: 0,
                            paid_by: Vec::new(),
                        },
                    );
                }
            }
        } else {
            item.needs_exact_probe = true;
        }
    }
    Ok(())
}

pub(super) fn can_use_single_pass_late_fee(input: &ServicingLoanInput) -> bool {
    input.changes.is_empty()
        && input.balance_modifications.is_empty()
        && input.interest_adjustments.is_empty()
        && input.rate_overrides.is_empty()
        && input.payment_overrides.is_empty()
        && input.due_date_overrides.is_empty()
        && input.opening.is_none()
        && input.small_balance_cents == 0
        && input.early_installments != EarlyInstallmentRule::OnDueDate
        && input.waterfall_scope != Some(WaterfallScope::AllDueBills)
        && !input.credit_unused_days_on_payoff.is_on()
        && input
            .deposits
            .iter()
            .all(|d| d.returned_date.is_none() && d.refunds.is_empty() && !d.is_adhoc_refund)
        && input.fees.iter().all(|f| f.waived_date.is_none())
}

pub(super) fn date_opt_in_window(s: &Option<String>, from: Ymd, through: Ymd) -> bool {
    match s {
        Some(raw) if !raw.trim().is_empty() => match Ymd::parse(raw) {
            Some(d) => d > from && d <= through,
            None => true, // Fail closed on unparseable date strings.
        },
        _ => false,
    }
}

pub(super) fn date_str_in_window(raw: &str, from: Ymd, through: Ymd) -> bool {
    match Ymd::parse(raw) {
        Some(d) => d > from && d <= through,
        None => true, // Fail closed on unparseable date strings.
    }
}


pub(super) struct LateFeeEvalArgs<'a> {
    pub(super) input: &'a ServicingLoanInput,
    pub(super) snapshot: Ymd,
    pub(super) as_known_on: Option<Ymd>,
    pub(super) base_rate_m: i64,
    pub(super) skip_projection: bool,
    pub(super) rate_timeline: &'a EffectiveRateTimeline,
    pub(super) bill_dates: &'a [(Ymd, Ymd)],
    pub(super) skipped_set: &'a HashSet<u32>,
    pub(super) highlights: ServicingHighlights,
    pub(super) summary: ServicingSummary,
    pub(super) tila: TilaDisclosure,
    pub(super) bills: Vec<ServicingBill>,
    pub(super) deposit_traces: Vec<DepositAllocationTrace>,
    pub(super) fee_ledger: Vec<ServicingFeeRecord>,
    pub(super) interest_adjustment_records: Vec<ServicingInterestAdjustmentRecord>,
    pub(super) accrual_lines: Vec<AccrualStretchLine>,
    pub(super) closing_snapshot: ServicingOpeningState,
    pub(super) warnings: Vec<ServicingWarning>,
    pub(super) modifications_records: Vec<ServicingModificationRecord>,
    pub(super) bill_gap_credits: &'a [BillGapCreditRecord],
    pub(super) amort_closing_deposits: &'a [String],
    pub(super) post_snapshot_dep_start: Option<usize>,
    pub(super) new_payments: Vec<(Ymd, i64)>,
    pub(super) payments_to_come: &'a [(Ymd, i64)],
}

/// The loan without any late fee, so an earlier late fee never makes a later one bigger (anti-pyramiding, #92, #293).
/// What late fees took before a hand-over is in `opening.withoutLateFees`.
fn without_late_fees(input: &ServicingLoanInput) -> ServicingLoanInput {
    let mut plain = input.clone();
    plain.late_fee_rule = None;
    plain.fees.retain(|f| f.kind != DatedFeeKind::Late);
    plain.per_term_fees.retain(|f| !is_late_per_term_fee(f));
    if let Some(state) = plain.opening.as_mut().and_then(|op| op.without_late_fees.take()) {
        plain.principal_cents = state.principal_cents;
        plain.term_months = state.payments_left;
        plain.changes.retain(|c| !state.pending_changes.iter().any(|p| p.id() == c.id()));
        plain.opening = Some(*state);
    }
    plain
}

/// Whether late fees took part of what was paid on this loan, before or after a hand-over.
fn carries_late_fees(input: &ServicingLoanInput) -> bool {
    input.fees.iter().any(|f| f.kind == DatedFeeKind::Late)
        || input.per_term_fees.iter().any(is_late_per_term_fee)
        || input.opening.as_ref().is_some_and(|op| op.without_late_fees.is_some())
}

/// `closingSnapshot.withoutLateFees`: the state of the loan on the snapshot day without late fees, if they took anything from it (#293).
fn closing_state_without_late_fees(
    rule: &ServicingLateFeeRule,
    charged: &ServicingLoanInput,
) -> Result<Option<Box<ServicingOpeningState>>, String> {
    let any = charged
        .fees
        .iter()
        .any(|f| f.kind == DatedFeeKind::Late && f.effective_date <= charged.snapshot_date)
        || charged.per_term_fees.iter().any(is_late_per_term_fee)
        || charged
            .opening
            .as_ref()
            .is_some_and(|op| op.without_late_fees.is_some());
    if !rule.anti_pyramiding
        || !any
        || !wants_report_section(charged, ServicingReportSection::ClosingSnapshot)
    {
        return Ok(None);
    }
    let state = evaluate_servicing_loan_with_opts(&without_late_fees(charged), true)?.closing_snapshot;
    Ok(Some(Box::new(state)))
}

pub(super) fn evaluate_contract_late_fees(
    args: LateFeeEvalArgs<'_>,
) -> Result<ServicingEvaluationReport, String> {
    let LateFeeEvalArgs {
        input,
        snapshot,
        as_known_on,
        base_rate_m,
        skip_projection,
        rate_timeline,
        bill_dates,
        skipped_set,
        highlights,
        summary,
        tila,
        mut bills,
        mut deposit_traces,
        fee_ledger,
        interest_adjustment_records,
        accrual_lines,
        mut closing_snapshot,
        warnings,
        modifications_records,
        bill_gap_credits,
        amort_closing_deposits,
        post_snapshot_dep_start,
        new_payments,
        payments_to_come,
    } = args;
    // Issue #92: Contract-driven late-fee evaluation & optional auto-application
    if let Some(ref rule) = input.late_fee_rule {
        let mut working = input.clone();
        working.late_fee_rule = None;
        let mut auto_added_any = false;
        let mut late_fee_checks: Vec<ServicingLateFeeCheck> = Vec::new();
        let mut matched_fee_indices: HashSet<usize> = HashSet::new();

        // Pre-index caller-supplied LATE fees known as of `as_known_on` and effective <= `snapshot`
        let caller_late_fees: Vec<(usize, Ymd, Option<Ymd>, i64)> = input
            .fees
            .iter()
            .enumerate()
            .filter_map(|(i, f)| {
                if f.kind != DatedFeeKind::Late {
                    return None;
                }
                if !event_known_on(&f.entered_date, as_known_on).unwrap_or(false) {
                    return None;
                }
                let eff = Ymd::parse(&f.effective_date)?;
                if eff > snapshot {
                    return None;
                }
                let bdd = f.bill_due_date.as_deref().filter(|s| !s.trim().is_empty()).and_then(Ymd::parse);
                Some((i, eff, bdd, f.amount_cents))
            })
            .collect();
        let mut match_caller_late_fees =
            |due_ymd: Ymd, next_due_opt: Option<Ymd>, fee_date: Ymd| -> Result<i64, String> {
                let mut total = 0i64;
                for &(fi, feff, bdd_opt, famt) in &caller_late_fees {
                    if matched_fee_indices.contains(&fi) {
                        continue;
                    }
                    let matches = match bdd_opt {
                        Some(bdd) => bdd == due_ymd,
                        None => {
                            feff >= due_ymd
                                && next_due_opt
                                    .is_none_or(|nd| feff < nd || (feff == fee_date && fee_date >= nd))
                        }
                    };
                    if matches {
                        total = checked_add_i64(total, famt, "chargedLateFee")?;
                        matched_fee_indices.insert(fi);
                    }
                }
                // #319 Point 2: also recognize manual/auto LATE fees already charged for this bill
                // before a handoff (`opening.unpaidBills[].chargedLateFeeCents`).
                if let Some(op) = input.opening.as_ref() {
                    for ub in &op.unpaid_bills {
                        if Ymd::parse(&ub.due_date) == Some(due_ymd) {
                            if let Some(cl) = ub.charged_late_fee_cents.filter(|&c| c > 0) {
                                total = checked_add_i64(total, cl, "openingChargedLateFee")?;
                            }
                        }
                    }
                }
                Ok(total)
            };

        // What is dated after a bill's due date can empty the bill (RE_AGE, MODIFY, ...). Its late fee stays: it was charged for the bill as it was.
        let changed_after = |due: Ymd| {
            let later = |s: &str, entered: &Option<String>| {
                event_known_on(entered, as_known_on).unwrap_or(false)
                    && Ymd::parse(s).is_some_and(|d| d > due && d <= snapshot)
            };
            input.changes.iter().any(|c| later(c.effective_date(), c.entered_date()))
                || input.balance_modifications.iter().any(|m| later(&m.effective_date, &m.entered_date))
                || input.interest_adjustments.iter().any(|a| later(&a.effective_date, &a.entered_date))
                || input.deposits.iter().any(|d| {
                    (d.active && later(&d.effective_date, &d.entered_date))
                        || d.refunds.iter().any(|r| later(&r.effective_date, &r.entered_date))
                })
        };
        // What a bill asked for on its own due date. The last bill takes in all later interest, and is $0.00 again after a payoff (#286);
        // any other bill can ask for less after a change, or after a payment that leaves less owed than the bill.
        let asked_on_due_date = |probe: &ServicingLoanInput, due: Ymd, now: i64| -> Result<i64, String> {
            if rule.calculation.mode != LateFeeCalcMode::PercentOfInstallment {
                return Ok(now);
            }
            let taken_over = probe.opening.as_ref().and_then(|o| Ymd::parse(&o.as_of));
            let mut on_due = probe.clone();
            on_due.snapshot_date = taken_over.map_or(due, |t| due.max(t)).to_iso();
            let rep = evaluate_servicing_loan_inner(&on_due, false, None, None, post_snapshot_dep_start, &[])?;
            let on_day = rep.bills.iter().find(|b| Ymd::parse(&b.due_date) == Some(due));
            Ok(on_day.map_or(now, |b| bill_pct_rule_base(b, probe.opening.as_ref())))
        };

        // Issue #113: O(B) single chronological pass for eligible late-fee evaluations.
        if can_use_single_pass_late_fee(input) {
            let mut cutoff_items: Vec<LateFeeCutoffItem> = Vec::new();
            let mut not_due_checks: Vec<(usize, ServicingLateFeeCheck)> = Vec::new();
            for (bi, (b, &(_, due_ymd))) in bills.iter().zip(bill_dates.iter()).enumerate() {
                if b.total_due_cents <= 0 && bi + 1 != bills.len() && !changed_after(due_ymd) {
                    continue;
                }
                let mut last_grace = due_ymd.add_days(rule.grace_days as i64);
                if rule.extend_grace_to_business_day {
                    let cal = rule
                        .holiday_calendar
                        .unwrap_or(crate::timing::HolidayCalendar::FederalReserve);
                    let custom_hols: Vec<Ymd> = rule
                        .custom_holidays
                        .iter()
                        .filter_map(|s| Ymd::parse(s))
                        .collect();
                    last_grace = cal.same_or_next_business_day(last_grace, &custom_hols);
                }
                let fee_date = last_grace.add_days(1);
                let next_due_opt = bill_dates.get(bi + 1).map(|&(_, d)| d);
                let charged_fee_cents = match_caller_late_fees(due_ymd, next_due_opt, fee_date)?;
                if fee_date > snapshot {
                    if charged_fee_cents > 0 {
                        not_due_checks.push((
                            bi,
                            ServicingLateFeeCheck {
                                bill_no: b.bill_no,
                                due_date: b.due_date.clone(),
                                last_grace_date: last_grace.to_iso(),
                                fee_date: fee_date.to_iso(),
                                unpaid_due_cents: 0,
                                expected_fee_cents: 0,
                                charged_fee_cents,
                                status: "NOT_DUE".into(),
                            },
                        ));
                    }
                    continue;
                }
                let suspended_on_fee_date = rate_timeline.is_suspended_at(fee_date);
                let is_bill_skipped = skipped_set.contains(&b.bill_no);
                let eligible = (!is_bill_skipped || rule.assess_on_skipped)
                    && (!suspended_on_fee_date || rule.assess_while_suspended)
                    && rule.max_occurrences_per_period > 0;
                if eligible {
                    cutoff_items.push(LateFeeCutoffItem {
                        bill_idx: bi,
                        bill_no: b.bill_no,
                        due_ymd,
                        last_grace,
                        fee_date,
                        charged_fee_cents,
                        bill_total_due: b.total_due_cents,
                        unpaid_after_grace: 0,
                        expected_fee_cents: 0,
                        needs_exact_probe: false,
                    });
                } else if charged_fee_cents > 0 {
                    not_due_checks.push((
                        bi,
                        ServicingLateFeeCheck {
                            bill_no: b.bill_no,
                            due_date: b.due_date.clone(),
                            last_grace_date: last_grace.to_iso(),
                            fee_date: fee_date.to_iso(),
                            unpaid_due_cents: 0,
                            expected_fee_cents: 0,
                            charged_fee_cents,
                            status: "NOT_DUE".into(),
                        },
                    ));
                }
            }
            cutoff_items.sort_by_key(|it| (it.last_grace, it.bill_idx));

            let mut pass_in = working.clone();
            if rule.anti_pyramiding {
                pass_in = without_late_fees(&pass_in);
            }
            pass_in.include = Some(vec![ServicingReportSection::Summary]);
            let mut hook = LateFeeCutoffHook {
                items: cutoff_items,
                next_idx: 0,
                rule,
                rounding_mode: input.rounding_mode,
                delinquency_threshold_cents: input.delinquency_threshold_cents,
                delinquency_threshold_pct_bps: input.delinquency_threshold_pct_bps,
                opening: input.opening.as_ref(),
                auto_added_fees: Vec::new(),
            };
            let _ = evaluate_servicing_loan_inner(&pass_in, true, None, Some(&mut hook), post_snapshot_dep_start, &[])?;
            working.fees.extend(hook.auto_added_fees);

            let mut collected: Vec<(usize, ServicingLateFeeCheck)> = not_due_checks;
            let mut probe_items: Vec<LateFeeCutoffItem> = hook.items;
            probe_items.sort_by_key(|it| it.bill_idx);
            for item in probe_items {
                let (unpaid_after_grace, expected_fee_cents) = if item.needs_exact_probe {
                    let mut probe = working.clone();
                    probe.snapshot_date = item.last_grace.to_iso();
                    probe.include = Some(vec![
                        ServicingReportSection::Bills,
                        ServicingReportSection::Summary,
                    ]);
                    if rule.anti_pyramiding {
                        probe = without_late_fees(&probe);
                    }
                    // Run full projection so grace-date probe reflects shortened/zeroed bills (#347).
                    let probe_rep = evaluate_servicing_loan_inner(&probe, false, None, None, post_snapshot_dep_start, &[])?;
                    let rem_on_grace = probe_rep
                        .bills
                        .iter()
                        .find(|pb| pb.due_date == item.due_ymd.to_iso())
                        .map(|pb| pb.remaining_due_cents)
                        .unwrap_or(0);
                    let raw_u = if probe_rep.summary.payoff_quote_cents <= 0 {
                        0
                    } else {
                        rem_on_grace.min(probe_rep.summary.payoff_quote_cents)
                    };
                    let bill_base_p = if input.delinquency_threshold_pct_bps.is_some() {
                        probe_rep
                            .bills
                            .iter()
                            .find(|pb| pb.due_date == item.due_ymd.to_iso())
                            .map_or(item.bill_total_due, |pb| bill_pct_rule_base(pb, input.opening.as_ref()).max(item.bill_total_due))
                    } else {
                        item.bill_total_due
                    };
                    let delinq_limit = bill_delinquency_limit_cents(
                        input.delinquency_threshold_cents,
                        input.delinquency_threshold_pct_bps,
                        bill_base_p,
                    );
                    let last_nz_p = probe_rep.bills.iter().rposition(|pb| pb.total_due_cents > 0);
                    let bill_idx_p = probe_rep
                        .bills
                        .iter()
                        .position(|pb| pb.due_date == item.due_ymd.to_iso());
                    let u = if bill_idx_p.is_some_and(|i| Some(i) == last_nz_p && item.last_grace > item.due_ymd)
                    {
                        if probe_rep.bills[bill_idx_p.unwrap()].days_past_due == 0 {
                            0
                        } else {
                            raw_u
                        }
                    } else {
                        let status = bill_idx_p.map_or(0, |i| {
                            status_remaining_of(
                                &probe_rep.bills,
                                i,
                                input.delinquency_threshold_pct_bps,
                                input.opening.as_ref(),
                                0,
                                None,
                            )
                        });
                        if raw_u.min(status) <= delinq_limit {
                            0
                        } else {
                            raw_u
                        }
                    };
                    let asked = if u > 0 {
                        asked_on_due_date(&probe, item.due_ymd, item.bill_total_due)?
                    } else {
                        item.bill_total_due
                    };
                    let exp = calc_late_fee_amount(
                        rule,
                        u,
                        asked,
                        input.rounding_mode,
                    )?;
                    if rule.apply_to_loan && exp > 0 && item.charged_fee_cents == 0 {
                        working.fees.push(ServicingDatedFee {
                            id: format!("AUTO_LATE_{}", item.due_ymd.to_iso()),
                            effective_date: item.fee_date.to_iso(),
                            entered_date: None,
                            kind: DatedFeeKind::Late,
                            amount_cents: exp,
                            waived_date: None,
                            waive_entered_date: None,
                            label: format!("Auto-assessed late fee for bill due {}", item.due_ymd.to_iso()),
                            bill_due_date: Some(item.due_ymd.to_iso()),
                        });
                    }
                    (u, exp)
                } else {
                    (item.unpaid_after_grace, item.expected_fee_cents)
                };
                if rule.apply_to_loan && expected_fee_cents > 0 && item.charged_fee_cents == 0 {
                    auto_added_any = true;
                }
                if expected_fee_cents > 0 || item.charged_fee_cents > 0 {
                    let effective_charged = if rule.apply_to_loan && item.charged_fee_cents == 0 {
                        expected_fee_cents
                    } else {
                        item.charged_fee_cents
                    };
                    let status = if expected_fee_cents == 0 && effective_charged > 0 {
                        "NOT_DUE"
                    } else if effective_charged == expected_fee_cents {
                        "MATCHES"
                    } else if effective_charged > expected_fee_cents {
                        "TOO_HIGH"
                    } else {
                        "MISSING"
                    };
                    collected.push((
                        item.bill_idx,
                        ServicingLateFeeCheck {
                            bill_no: item.bill_no,
                            due_date: item.due_ymd.to_iso(),
                            last_grace_date: item.last_grace.to_iso(),
                            fee_date: item.fee_date.to_iso(),
                            unpaid_due_cents: unpaid_after_grace,
                            expected_fee_cents,
                            charged_fee_cents: effective_charged,
                            status: status.into(),
                        },
                    ));
                }
            }
            collected.sort_by_key(|(bi, _)| *bi);
            late_fee_checks = collected.into_iter().map(|(_, c)| c).collect();
        } else {
        let handoff = input.opening.as_ref().and_then(|o| Ymd::parse(&o.as_of));
        for (bi, (b, &(_, due_ymd))) in bills.iter().zip(bill_dates.iter()).enumerate() {
            if b.total_due_cents <= 0 && bi + 1 != bills.len() && !changed_after(due_ymd) {
                continue;
            }
            let mut last_grace = due_ymd.add_days(rule.grace_days as i64);
            if rule.extend_grace_to_business_day {
                let cal = rule
                    .holiday_calendar
                    .unwrap_or(crate::timing::HolidayCalendar::FederalReserve);
                let custom_hols: Vec<Ymd> = rule
                    .custom_holidays
                    .iter()
                    .filter_map(|s| Ymd::parse(s))
                    .collect();
                last_grace = cal.same_or_next_business_day(last_grace, &custom_hols);
            }
            let mut fee_date = last_grace.add_days(1);
            let next_due_opt = bill_dates.get(bi + 1).map(|&(_, d)| d);

            if fee_date > snapshot {
                let charged_fee_cents = match_caller_late_fees(due_ymd, next_due_opt, fee_date)?;
                if charged_fee_cents > 0 {
                    late_fee_checks.push(ServicingLateFeeCheck {
                        bill_no: b.bill_no,
                        due_date: b.due_date.clone(),
                        last_grace_date: last_grace.to_iso(),
                        fee_date: fee_date.to_iso(),
                        unpaid_due_cents: 0,
                        expected_fee_cents: 0,
                        charged_fee_cents,
                        status: "NOT_DUE".into(),
                    });
                }
                continue;
            }

            let suspended_on_fee_date = rate_timeline.is_suspended_at(fee_date);
            let is_bill_skipped = skipped_set.contains(&b.bill_no);
            // A fee day on or before handoff was judged prior to takeover and belongs in `opening` (#124).
            let eligible = handoff.is_none_or(|h| fee_date > h)
                && (!is_bill_skipped || rule.assess_on_skipped)
                && (!suspended_on_fee_date || rule.assess_while_suspended)
                && rule.max_occurrences_per_period > 0;

            let mut asked = bill_pct_rule_base(b, input.opening.as_ref());
            let unpaid_after_grace = if eligible {
                let mut probe = working.clone();
                probe.snapshot_date = last_grace.to_iso();
                probe.include = Some(vec![
                    ServicingReportSection::Bills,
                    ServicingReportSection::Summary,
                ]);
                if rule.anti_pyramiding {
                    // Anti-pyramiding (#92, #293): ignore prior LATE fees when deciding whether a bill is late!
                    probe = without_late_fees(&probe);
                }
                let unpaid_on_grace = |p: &ServicingLoanInput| -> Result<i64, String> {
                    // Run full projection so grace-date probe reflects shortened/zeroed bills (#347).
                    let rep = evaluate_servicing_loan_inner(p, false, None, None, post_snapshot_dep_start, &[])?;
                    // Match both dueDate and billNo first so two bills sharing a dueDate after MODIFY(KEEP) stay distinct (#313 Point 1).
                    let bill_idx_r = rep
                        .bills
                        .iter()
                        .position(|pb| pb.due_date == b.due_date && pb.bill_no == b.bill_no)
                        .or_else(|| rep.bills.iter().position(|pb| pb.due_date == b.due_date));
                    let rem = bill_idx_r.map_or(0, |i| rep.bills[i].remaining_due_cents);
                    let raw_u = rem.min(rep.summary.payoff_quote_cents.max(0));
                    let base_of = |q: &ServicingBill| {
                        if input.delinquency_threshold_pct_bps.is_some() {
                            bill_pct_rule_base(q, input.opening.as_ref())
                        } else {
                            q.total_due_cents
                        }
                    };
                    let bill_base_r = bill_idx_r
                        .map_or(0, |i| base_of(&rep.bills[i]))
                        .max(base_of(b));
                    let delinq_limit = bill_delinquency_limit_cents(
                        input.delinquency_threshold_cents,
                        input.delinquency_threshold_pct_bps,
                        bill_base_r,
                    );
                    let last_nz_r = rep.bills.iter().rposition(|pb| pb.total_due_cents > 0);
                    let b_due_ymd = Ymd::parse(&b.due_date);
                    if bill_idx_r.is_some_and(|i| {
                        Some(i) == last_nz_r && b_due_ymd.is_some_and(|bd| last_grace > bd)
                    }) {
                        Ok(if rep.bills[bill_idx_r.unwrap()].days_past_due == 0 {
                            0
                        } else {
                            raw_u
                        })
                    } else {
                        let status = bill_idx_r.map_or(0, |i| {
                            status_remaining_of(
                                &rep.bills,
                                i,
                                input.delinquency_threshold_pct_bps,
                                input.opening.as_ref(),
                                0,
                                None,
                            )
                        });
                        Ok(if raw_u.min(status) <= delinq_limit {
                            0
                        } else {
                            raw_u
                        })
                    }
                };
                // Without its late fees the loan can ask for another amount than the borrower was asked for (interest added
                // to the principal, a recalculated payment): the bill must be unpaid on the loan as it is, too.
                let late_on_grace = |plain: &ServicingLoanInput| -> Result<i64, String> {
                    let unpaid = unpaid_on_grace(plain)?;
                    if unpaid == 0 || !rule.anti_pyramiding || !carries_late_fees(&working) {
                        return Ok(unpaid);
                    }
                    let mut as_billed = working.clone();
                    as_billed.snapshot_date = plain.snapshot_date.clone();
                    as_billed.include = plain.include.clone();
                    as_billed.deposits = plain.deposits.clone();
                    Ok(unpaid.min(unpaid_on_grace(&as_billed)?))
                };
                let mut unpaid = late_on_grace(&probe)?;
                if unpaid == 0 {
                    // A payment returned after grace days leaves the bill late from the return date (#124).
                    let mut backs: Vec<(Ymd, usize)> = Vec::new();
                    for (i, d) in probe.deposits.iter().enumerate() {
                        let back = d.returned_date.as_deref().and_then(Ymd::parse);
                        let known = event_known_on(&d.entered_date, as_known_on)?
                            && event_known_on(&d.return_entered_date, as_known_on)?;
                        if let (true, true, Some(rd)) = (d.active, known, back) {
                            if rd > last_grace
                                && rd <= snapshot
                                && Ymd::parse(&d.effective_date).is_some_and(|e| e <= last_grace)
                            {
                                backs.push((rd, i));
                            }
                        }
                    }
                    backs.sort();
                    let mut k = 0usize;
                    while k < backs.len() {
                        let rd = backs[k].0;
                        while k < backs.len() && backs[k].0 == rd {
                            probe.deposits[backs[k].1].active = false;
                            k += 1;
                        }
                        unpaid = late_on_grace(&probe)?;
                        if unpaid > 0 {
                            fee_date = rd.max(fee_date);
                            if !rule.assess_while_suspended && rate_timeline.is_suspended_at(fee_date) {
                                unpaid = 0;
                            }
                            break;
                        }
                    }
                }
                if unpaid > 0 {
                    asked = asked_on_due_date(&probe, due_ymd, asked)?;
                }
                unpaid
            } else {
                0
            };

            let expected_fee_cents =
                calc_late_fee_amount(rule, unpaid_after_grace, asked, input.rounding_mode)?;
            let charged_fee_cents = match_caller_late_fees(due_ymd, next_due_opt, fee_date)?;

            if rule.apply_to_loan && expected_fee_cents > 0 && charged_fee_cents == 0 {
                let mut fee_id = format!("AUTO_LATE_{}", b.due_date);
                if working.fees.iter().any(|f| f.id == fee_id) {
                    fee_id = format!("{}_BILL_{}", fee_id, b.bill_no);
                }
                working.fees.push(ServicingDatedFee {
                    id: fee_id,
                    effective_date: fee_date.to_iso(),
                    entered_date: None,
                    kind: DatedFeeKind::Late,
                    amount_cents: expected_fee_cents,
                    waived_date: None,
                    waive_entered_date: None,
                    label: format!("Auto-assessed late fee for bill due {}", b.due_date),
                    bill_due_date: Some(b.due_date.clone()),
                });
                auto_added_any = true;
            }

            if expected_fee_cents > 0 || charged_fee_cents > 0 {
                let effective_charged = if rule.apply_to_loan && charged_fee_cents == 0 {
                    expected_fee_cents
                } else {
                    charged_fee_cents
                };
                let status = if expected_fee_cents == 0 && effective_charged > 0 {
                    "NOT_DUE"
                } else if effective_charged == expected_fee_cents {
                    "MATCHES"
                } else if effective_charged > expected_fee_cents {
                    "TOO_HIGH"
                } else {
                    "MISSING"
                };
                late_fee_checks.push(ServicingLateFeeCheck {
                    bill_no: b.bill_no,
                    due_date: b.due_date.clone(),
                    last_grace_date: last_grace.to_iso(),
                    fee_date: fee_date.to_iso(),
                    unpaid_due_cents: unpaid_after_grace,
                    expected_fee_cents,
                    charged_fee_cents: effective_charged,
                    status: status.into(),
                });
            }
        }
        }

        if auto_added_any || input.small_balance_cents > 0 {
            let mut applied_rep = evaluate_servicing_loan_inner(
                &working,
                skip_projection,
                None,
                None,
                post_snapshot_dep_start,
                payments_to_come,
            )?;
            applied_rep.closing_snapshot.without_late_fees = closing_state_without_late_fees(rule, &working)?;
            if wants_report_section(input, ServicingReportSection::LateFees) {
                applied_rep.late_fees = late_fee_checks;
            }
            return Ok(applied_rep);
        }

        let nsc_final = non_slice_credits_for(&bills, bill_gap_credits);
        if input.billing_model == BillingModel::Amortized {
            put_closing_payments_on_bills(&mut bills, &mut deposit_traces, amort_closing_deposits);
            sync_bill_payment_slices_to_totals(&mut bills, &mut deposit_traces, &nsc_final);
        } else {
            sync_bill_payment_slices_to_totals(&mut bills, &mut deposit_traces, &nsc_final);
            split_bill_lines_like_payments(&mut bills, &mut deposit_traces, None, &[]);
        }

        let markdown_explanation = build_markdown_explanation(input, base_rate_m, &tila, &summary, &highlights);
        closing_snapshot.without_late_fees = closing_state_without_late_fees(rule, &working)?;

        return Ok(ServicingEvaluationReport {
            core_version: env!("CARGO_PKG_VERSION").to_string(),
            loan_id: input.id.clone(),
            loan_name: input.name.clone(),
            snapshot_date: input.snapshot_date.clone(),
            highlights,
            summary,
            tila: if wants_report_section(input, ServicingReportSection::Tila) { tila } else { TilaDisclosure::default() },
            bills: if wants_report_section(input, ServicingReportSection::Bills) { bills } else { Vec::new() },
            deposit_traces: if wants_report_section(input, ServicingReportSection::DepositTraces) { deposit_traces } else { Vec::new() },
            fee_ledger: if wants_report_section(input, ServicingReportSection::FeeLedger) { fee_ledger } else { Vec::new() },
            interest_adjustments: if wants_report_section(input, ServicingReportSection::InterestAdjustments) { interest_adjustment_records } else { Vec::new() },
            accrual_lines: if wants_report_section(input, ServicingReportSection::AccrualLines) { accrual_lines } else { Vec::new() },
            closing_snapshot: if wants_report_section(input, ServicingReportSection::ClosingSnapshot) { closing_snapshot } else { ServicingOpeningState::default() },
            markdown_explanation,
            warnings: if wants_report_section(input, ServicingReportSection::Warnings) { warnings } else { Vec::new() },
            late_fees: if wants_report_section(input, ServicingReportSection::LateFees) { late_fee_checks } else { Vec::new() },
            modifications: if wants_report_section(input, ServicingReportSection::Modifications) { modifications_records } else { Vec::new() },
            amounts_asked: Vec::new(),
            certificate: None,
            included_sections: input.include.clone(),
            new_payments,
        });
    }

    unreachable!("evaluate_contract_late_fees called only when input.late_fee_rule.is_some()")
}
