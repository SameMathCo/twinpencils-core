use super::helpers::fmt_usd;
use super::rate_timeline::EffectiveRateTimeline;
use super::schedule_state::BeforeForecast;
use super::types::*;
use crate::date::Ymd;
use crate::dsi::{AccrualStretchLine, DsiExactCarry, WithinBillingPeriodAccrual};
use crate::tila::TilaDisclosure;
use std::collections::{HashMap, HashSet};

pub(super) type SplitPair = (Ymd, i64, Option<i64>);
pub(super) type OpeningUnpaidTuple = (Ymd, i64, Option<i64>, Option<i64>);
pub(super) type PrepaidPeriodTuple = (Ymd, Ymd, i64, i64);
pub(super) type LateFeeCreditTuple = (String, Ymd, u32, i64);
pub(super) type DsiStretchOrigin = (Ymd, i64, Option<DsiExactCarry>);
pub(super) type AmortPostNearPayoff = (Ymd, i64, i64);
pub(super) type PayoffScheduleOut<'a> = Option<(Ymd, &'a mut Option<Vec<PayoffScheduleDay>>)>;
pub(super) type ParsedIntAdj<'a> = (Ymd, usize, &'a ServicingInterestAdjustment);

pub(super) struct ParsedOpening<'a> {
    pub(super) as_of: Ymd,
    pub(super) next_due: Option<Ymd>,
    pub(super) op: &'a ServicingOpeningState,
    pub(super) unpaid_bills: Vec<OpeningUnpaidTuple>,
    pub(super) charged_through: Option<Ymd>,
    pub(super) current_period_start: Option<Ymd>,
    pub(super) exact_carry: Option<DsiExactCarry>,
    pub(super) due_days: Option<[u8; 2]>,
}

pub(super) struct ParsedChange<'a> {
    pub(super) eff: Ymd,
    pub(super) idx: usize,
    pub(super) change: &'a ServicingChange,
}

pub(super) struct DsiClosingState {
    pub(super) dsi_principal: i64,
    pub(super) dsi_unpaid_interest: i64,
    pub(super) dsi_closing_unpaid_interest: i64,
    pub(super) dsi_neg_int_adj_credits: i64,
    pub(super) dsi_closing_carry: Option<DsiExactCarry>,
    pub(super) dsi_closing_stretch_origin: Option<DsiStretchOrigin>,
    pub(super) dsi_wbp_closing_state: Option<WithinBillingPeriodAccrual>,
}

pub(super) struct MobClosingState {
    pub(super) mob_closing_last_assessed: Option<Ymd>,
    pub(super) mob_closing_next_bill_idx: usize,
    pub(super) mob_closing_billed_unpaid_interest: i64,
    pub(super) mob_closing_open_billed_prin: i64,
    pub(super) mob_closing_stub_interest: i64,
    pub(super) mob_closing_split: Option<SplitPair>,
    pub(super) mob_closing_split_wps: Option<SplitPair>,
    pub(super) mob_closing_split_deltas: Vec<ServicingOpeningSplitDelta>,
    pub(super) mob_closing_charged_ahead: Vec<ServicingOpeningPrepaidPeriod>,
    /// Interest of a month that a payment ahead of its due date was charged: the bill index and the amount (#378).
    pub(super) mob_closing_charged_early: Vec<(usize, i64)>,
}

pub(super) struct AmortClosingState {
    pub(super) amort_paid_off: bool,
    pub(super) amort_forgiven_prin: i64,
    pub(super) amort_int_credit_to_prin: i64,
    pub(super) amort_opening_int_remaining: i64,
    pub(super) amort_closing_split: Option<SplitPair>,
    pub(super) amort_closing_stub_earned: Option<i64>,
    pub(super) amort_unapplied_int_credit_final: i64,
    pub(super) amort_fee_pushed_int_final: i64,
    pub(super) amort_io_overpaid_credit_final: i64,
    pub(super) amort_opening_prin_reclass: i64,
    pub(super) amort_unmatched_refund_prin: i64,
    pub(super) amort_prin_timeline_final: Vec<(Ymd, i64)>,
    pub(super) amort_post_near_payoff_final: Option<AmortPostNearPayoff>,
    /// Principal the bills ask above the schedule since the last due date (#277).
    pub(super) prin_asked_on_last_due: i64,
    /// What the payoff counts on, from before changes after the snapshot planned the bills to come again (#371).
    pub(super) before_forecast: Option<BeforeForecast>,
}

pub(super) struct PostLoopContext<'a> {
    pub(super) input: &'a ServicingLoanInput,
    pub(super) skip_projection: bool,
    pub(super) start: Ymd,
    pub(super) schedule_start: Ymd,
    pub(super) snapshot: Ymd,
    pub(super) ppy_u32: u32,
    pub(super) initial_balance: i64,
    pub(super) initial_pmt: i64,
    pub(super) active_regular_pmt: i64,
    pub(super) closing_regular_pmt: i64,
    pub(super) balloon_cents: i64,
    pub(super) effective_base_rate_m: i64,
    pub(super) rate_timeline: &'a EffectiveRateTimeline,
    pub(super) rate_overrides_m: &'a [(Ymd, i64)],
    pub(super) accrual_suspended_as_of_snapshot: bool,
    pub(super) cancel_date_as_of: Option<Ymd>,
    pub(super) active_freq: PaymentFrequency,
    pub(super) active_sm_pair: [u8; 2],
    pub(super) active_io_periods: u32,
    pub(super) onboarding_unpaid_count: usize,
    pub(super) effective_first_anchor: u8,
    pub(super) effective_anchor_opt: Option<u8>,
    pub(super) post_last_bill_anchor: u8,
    pub(super) use_anchor_for_conv: bool,
    pub(super) opening_parsed: &'a Option<ParsedOpening<'a>>,
    pub(super) opening_split_opt: Option<SplitPair>,
    pub(super) opening_stub_opt: Option<(Ymd, i64)>,
    pub(super) opening_next_bill_int: i64,
    pub(super) opening_at_end_int: i64,
    pub(super) opening_deferred_int: i64,
    pub(super) opening_charged_through: Option<Ymd>,
    pub(super) opening_prepaid_periods: &'a [PrepaidPeriodTuple],
    pub(super) opening_prepaid_io: &'a [bool],
    pub(super) opening_prepaid_io_orig_open: &'a [i64],
    pub(super) parsed_changes: &'a [ParsedChange<'a>],
    pub(super) parsed_int_adjs: &'a [ParsedIntAdj<'a>],
    pub(super) agreement_days: &'a [Ymd],
    pub(super) active_due_dates: &'a [Ymd],
    pub(super) period_anchor_days: &'a [u8],
    pub(super) period_freqs: &'a [PaymentFrequency],
    pub(super) period_sm_pairs: &'a [[u8; 2]],
    pub(super) anchor_schedule: &'a [(Ymd, u8)],
    pub(super) overridden_bill_dates: &'a HashSet<Ymd>,
    pub(super) skipped_set: &'a HashSet<u32>,
    pub(super) skip_interest_rule_by_period: &'a HashMap<u32, SkipInterestRule>,
    pub(super) waived_skip_intervals: &'a [(Ymd, Ymd)],
    pub(super) at_end_skip_intervals: &'a [(Ymd, Ymd)],
    pub(super) is_io_bill: &'a [bool],
    pub(super) next_bill_carried_after: &'a [i64],
    pub(super) deferred_carried_after: &'a [i64],
    pub(super) at_end_carried_after: &'a [i64],
    pub(super) bill_dates: &'a [(Ymd, Ymd)],
    pub(super) bill_reopen_due_floor: &'a [Option<Ymd>],
    pub(super) bill_period_accrued_by_due: &'a HashMap<Ymd, i64>,
    pub(super) mob_forced_by_days: &'a HashSet<u32>,
    pub(super) bal_mods: &'a [(Ymd, i64)],
    pub(super) bal_mods_as_of_snapshot: &'a [(Ymd, i64)],
    pub(super) principal_moves: &'a [(Ymd, i64)],
    pub(super) amort_paid_ahead: &'a [(Ymd, i64)],
    pub(super) amort_refund_moves: &'a [(Ymd, i64)],
    pub(super) dated_fees: &'a [super::helpers::DatedFeeState],
    pub(super) late_fee_credits: &'a [LateFeeCreditTuple],
    pub(super) default_waterfall: &'a [String],
    pub(super) modifications_records: &'a [ServicingModificationRecord],
    pub(super) live_recalc_occurred: bool,
    pub(super) reopened_on_any: Option<Ymd>,
    pub(super) applied_due_date_changes: usize,
    pub(super) applied_term_changes: usize,
    pub(super) applied_rate_changes: usize,
    pub(super) applied_payment_changes: usize,
    pub(super) total_capitalized_principal_cents: i64,
    pub(super) total_set_aside_from_principal_cents: i64,
    pub(super) total_forgiven_cents: i64,
    pub(super) written_off_small_balance_cents: i64,
    pub(super) total_refunded_cents: i64,
    pub(super) total_interest_adjustments_cents: i64,
    pub(super) settled_origination_fee_rebate_cents: i64,
    pub(super) closing_at_end_int: i64,
    pub(super) closing_next_bill_paid_int: i64,
    pub(super) post_maturity_interest_cents: i64,
}

pub(super) struct PostLoopMut<'a> {
    pub(super) bills: &'a mut Vec<ServicingBill>,
    pub(super) deposit_traces: &'a mut Vec<DepositAllocationTrace>,
    pub(super) accrual_lines: &'a mut Vec<AccrualStretchLine>,
    pub(super) warnings: &'a mut Vec<ServicingWarning>,
    pub(super) paid_off_date: &'a mut Option<Ymd>,
    pub(super) set_aside_cents: &'a mut i64,
    pub(super) held_early_payments_cents: &'a mut i64,
    pub(super) total_overpayment_cents: &'a mut i64,
    pub(super) unused_interest_credit_cents: &'a mut i64,
    pub(super) closing_next_bill_int: &'a mut i64,
    pub(super) closing_at_end_int_for_snap: &'a mut i64,
}

pub(super) struct ClassifyBillsOutput {
    pub(super) remaining_principal: i64,
    pub(super) accrued_interest_to_snapshot_cents: i64,
    pub(super) payoff_quote_cents: i64,
    pub(super) per_diem_micro_cents: i64,
    pub(super) payoff_accrual_principal_cents: i64,
    pub(super) amort_ledger_principal_for_handoff: i64,
    pub(super) unearned_interest_paid_cents: i64,
    pub(super) is_paid_in_full: bool,
    pub(super) written_off_small_balance_cents: i64,
    pub(super) origination_fee_rebate_cents: i64,
    pub(super) unpaid_fees_now: i64,
    pub(super) fee_ledger: Vec<ServicingFeeRecord>,
    pub(super) bills_paid: usize,
    pub(super) open_bill_count: usize,
    pub(super) max_days_past_due: i64,
    pub(super) total_past_due_cents: i64,
    pub(super) last_satisfied_bill_no: Option<u32>,
    pub(super) next_upcoming_due_date: Option<String>,
    pub(super) total_paid_principal: i64,
    pub(super) total_paid_interest: i64,
    pub(super) total_paid_fees: i64,
    pub(super) total_scheduled_interest_cents: i64,
    pub(super) total_scheduled_fees_cents: i64,
    pub(super) last_bill_orig_total_due: Option<i64>,
}

pub(super) fn wants_report_section(input: &ServicingLoanInput, sec: ServicingReportSection) -> bool {
    match &input.include {
        None => true,
        Some(list) => list.contains(&sec),
    }
}

pub(super) fn build_markdown_explanation(
    input: &ServicingLoanInput,
    base_rate_m: i64,
    tila: &TilaDisclosure,
    summary: &ServicingSummary,
    highlights: &ServicingHighlights,
) -> String {
    if !wants_report_section(input, ServicingReportSection::Markdown) {
        return String::new();
    }
    format!(
        "# Loan Servicing Summary — {} ({})\n\n\
        - **Snapshot Date:** `{}`\n\
        - **Contract Terms:** {} principal · {:.3}% initial note rate · {} periods (+{} extension) · `{:?}` / `{:?}`\n\
        - **Allocation Strategy:** `{:?}` · **Day-Count:** `{:?}` · **Rounding:** `{:?}`\n\
        - **TILA Disclosure:** APR **{:.2}%** · Amount Financed **{}** · Finance Charge **{}** · Total of Payments **{}**\n\
        - **Current Status:** Remaining Principal **{}** · Bills Paid **{}/{}** · Past Due **{} ({}d)** · Unpaid Fees **{}** · Payoff Quote **{}**\n",
        input.name,
        input.id,
        input.snapshot_date,
        fmt_usd(input.principal_cents),
        (base_rate_m as f64) / 10_000.0,
        input.term_months,
        input.term_extension_months,
        input.billing_model,
        input.payment_frequency,
        input.allocation_strategy,
        input.convention,
        input.rounding_mode,
        tila.annual_percentage_rate_pct,
        fmt_usd(tila.amount_financed_cents),
        fmt_usd(tila.finance_charge_cents),
        fmt_usd(tila.total_of_payments_cents),
        fmt_usd(summary.remaining_principal_cents),
        summary.bills_paid,
        summary.bills_total,
        fmt_usd(summary.total_past_due_cents),
        highlights.days_past_due,
        fmt_usd(summary.unpaid_fees_cents),
        fmt_usd(summary.payoff_quote_cents),
    )
}
