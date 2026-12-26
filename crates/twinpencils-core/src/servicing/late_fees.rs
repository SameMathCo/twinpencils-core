use super::helpers::DatedFeeState;
use super::types::*;
use crate::date::Ymd;
use crate::rounding::{round_rational, RoundingMode};
use crate::i128_to_i64_checked;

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
        if rem_on_grace <= hook.delinquency_threshold_cents {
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
        let has_later_nz = bills
            .get(item.bill_idx + 1..)
            .is_some_and(|tail| tail.iter().any(|b| b.total_due_cents > 0));
        let amort_ok = !is_amort
            || bills[due_end..]
                .iter()
                .all(|b| b.paid_interest_cents == 0);
        if live_principal > due_rem_sum && has_later_nz && amort_ok {
            item.unpaid_after_grace = rem_on_grace;
            item.expected_fee_cents = calc_late_fee_amount(
                hook.rule,
                rem_on_grace,
                item.bill_total_due,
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
        && !input.credit_unused_days_on_payoff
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

