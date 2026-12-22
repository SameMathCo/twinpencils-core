//! Deterministic Daily Simple Interest (DSI) accrual & payment allocation engine.
//! Supports variable/stepped rate schedules, all 6 day-count conventions (including cross-year
//! ACTUAL/ACTUAL ISDA splits), early/late receipts, unpaid interest carry without silent
//! negative amortization, and zero-float i128 rational math.

use crate::calendar::{days_between_convention, try_interest_cents_for_interval, DayCountConvention};
use crate::date::Ymd;
use crate::rounding::RoundingMode;
use crate::{checked_add_i64, checked_sub_i64, i128_to_i64_checked, MAX_MONETARY_CENTS};
use serde::{Deserialize, Serialize};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DsiRateSegment {
    pub effective_date: String,
    pub annual_rate_bps: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DsiReceipt {
    pub id: String,
    pub date: String,
    pub amount_cents: i64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DsiInput {
    pub start_date: String,
    pub principal_cents: i64,
    pub annual_rate_bps: i64,
    pub convention: DayCountConvention,
    pub rounding_mode: RoundingMode,
    #[serde(default)]
    pub rate_changes: Vec<DsiRateSegment>,
    pub payments: Vec<DsiReceipt>,
    #[serde(default)]
    pub as_of: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DsiStep {
    pub id: String,
    pub date: String,
    pub days_elapsed: i64,
    pub opening_principal_cents: i64,
    pub opening_unpaid_interest_cents: i64,
    pub accrued_interest_cents: i64,
    pub payment_cents: i64,
    pub applied_interest_cents: i64,
    pub applied_principal_cents: i64,
    pub closing_unpaid_interest_cents: i64,
    pub closing_principal_cents: i64,
    pub effective_rate_bps: i64,
    pub shortfall_carried: bool,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DsiReport {
    pub start_date: String,
    pub as_of: String,
    pub convention: DayCountConvention,
    pub rounding_mode: RoundingMode,
    pub total_accrued_interest_cents: i64,
    pub total_paid_interest_cents: i64,
    pub total_paid_principal_cents: i64,
    pub ending_unpaid_interest_cents: i64,
    pub ending_principal_cents: i64,
    pub payoff_as_of_cents: i64,
    pub steps: Vec<DsiStep>,
}

/// Accrue exact interest over `[from, to)` honoring any mid-interval rate changes.
pub(crate) fn accrue_across_rates(
    principal_cents: i64,
    from: Ymd,
    to: Ymd,
    base_rate_bps: i64,
    rate_changes: &[(Ymd, i64)],
    conv: DayCountConvention,
    mode: RoundingMode,
) -> Result<(i64, i64), String> {
    if to <= from || principal_cents <= 0 {
        let rate_at_end = rate_changes
            .iter()
            .rev()
            .find(|(d, _)| *d <= to)
            .map(|(_, r)| *r)
            .unwrap_or(base_rate_bps);
        return Ok((0, rate_at_end));
    }
    // Collect active boundary dates strictly inside (from, to)
    let mut cursor = from;
    let mut total_interest = 0i64;
    let mut active_rate = rate_changes
        .iter()
        .rev()
        .find(|(d, _)| *d <= from)
        .map(|(_, r)| *r)
        .unwrap_or(base_rate_bps);

    for &(rc_date, rc_rate) in rate_changes {
        if rc_date > cursor && rc_date < to {
            let seg = try_interest_cents_for_interval(
                principal_cents,
                active_rate,
                cursor,
                rc_date,
                conv,
                mode,
            )?;
            total_interest = checked_add_i64(total_interest, seg, "accruedInterestCents")?;
            cursor = rc_date;
            active_rate = rc_rate;
        } else if rc_date <= cursor {
            active_rate = rc_rate;
        }
    }
    let tail = try_interest_cents_for_interval(principal_cents, active_rate, cursor, to, conv, mode)?;
    total_interest = checked_add_i64(total_interest, tail, "accruedInterestCents")?;

    // Rate active on `to` itself (if a rate change lands exactly on `to`)
    let end_rate = rate_changes
        .iter()
        .rev()
        .find(|(d, _)| *d <= to)
        .map(|(_, r)| *r)
        .unwrap_or(active_rate);
    Ok((total_interest, end_rate))
}

/// Replay a Daily Simple Interest (DSI) loan chronologically.
/// Guarantees zero silent negative amortization: unpaid interest carries in its own bucket
/// (`closing_unpaid_interest_cents`) and never inflates principal.
pub fn replay_dsi_loan(input: &DsiInput) -> Result<DsiReport, String> {
    let start = Ymd::parse(&input.start_date)
        .ok_or_else(|| format!("Invalid startDate: {}", input.start_date))?;
    if !(1..=MAX_MONETARY_CENTS).contains(&input.principal_cents) {
        return Err(format!("principalCents must be 1..{}", MAX_MONETARY_CENTS));
    }
    if !(0..=100_000).contains(&input.annual_rate_bps) {
        return Err("annualRateBps must be 0..100000".into());
    }

    let mut rates: Vec<(Ymd, i64)> = Vec::with_capacity(input.rate_changes.len());
    for rc in &input.rate_changes {
        let d = Ymd::parse(&rc.effective_date)
            .ok_or_else(|| format!("Invalid rate change date: {}", rc.effective_date))?;
        if !(0..=100_000).contains(&rc.annual_rate_bps) {
            return Err("Rate change annualRateBps must be 0..100000".into());
        }
        rates.push((d, rc.annual_rate_bps));
    }
    rates.sort_by_key(|(d, _)| *d);

    let mut payments: Vec<(Ymd, usize, &DsiReceipt)> = Vec::with_capacity(input.payments.len());
    for (idx, p) in input.payments.iter().enumerate() {
        let d = Ymd::parse(&p.date).ok_or_else(|| format!("Invalid payment date for {}", p.id))?;
        if d < start {
            return Err(format!("Payment {} ({}) is before startDate {}", p.id, p.date, start));
        }
        if !(1..=MAX_MONETARY_CENTS).contains(&p.amount_cents) {
            return Err(format!(
                "Payment {} amount must be 1..{}",
                p.id, MAX_MONETARY_CENTS
            ));
        }
        payments.push((d, idx, p));
    }
    payments.sort_by_key(|(d, idx, _)| (*d, *idx));

    let last_pay_date = payments.last().map(|(d, _, _)| *d).unwrap_or(start);
    let as_of = match &input.as_of {
        Some(s) if !s.trim().is_empty() => {
            let parsed = Ymd::parse(s).ok_or_else(|| format!("Invalid asOf date: {}", s))?;
            if parsed < last_pay_date {
                return Err(format!("asOf ({}) cannot precede last payment ({})", parsed, last_pay_date));
            }
            parsed
        }
        _ => last_pay_date,
    };

    let mut principal = input.principal_cents;
    let mut unpaid_interest = 0i64;
    let mut last_date = start;

    let mut total_accrued_interest = 0i64;
    let mut total_paid_interest = 0i64;
    let mut total_paid_principal = 0i64;
    let mut steps = Vec::with_capacity(payments.len());

    for (pay_date, _, p) in payments {
        let opening_principal = principal;
        let opening_unpaid = unpaid_interest;
        let days_elapsed = days_between_convention(last_date, pay_date, input.convention);
        let (accrued, eff_rate) = accrue_across_rates(
            principal,
            last_date,
            pay_date,
            input.annual_rate_bps,
            &rates,
            input.convention,
            input.rounding_mode,
        )?;
        total_accrued_interest = checked_add_i64(total_accrued_interest, accrued, "totalAccruedInterestCents")?;
        let interest_due = checked_add_i64(unpaid_interest, accrued, "interestDueCents")?;

        let applied_interest = p.amount_cents.min(interest_due);
        let remaining_after_interest = p.amount_cents - applied_interest;
        unpaid_interest = interest_due - applied_interest;

        let applied_principal = remaining_after_interest.min(principal);
        principal -= applied_principal;

        total_paid_interest = checked_add_i64(total_paid_interest, applied_interest, "totalPaidInterestCents")?;
        total_paid_principal = checked_add_i64(total_paid_principal, applied_principal, "totalPaidPrincipalCents")?;
        last_date = pay_date;

        steps.push(DsiStep {
            id: p.id.clone(),
            date: pay_date.to_iso(),
            days_elapsed,
            opening_principal_cents: opening_principal,
            opening_unpaid_interest_cents: opening_unpaid,
            accrued_interest_cents: accrued,
            payment_cents: p.amount_cents,
            applied_interest_cents: applied_interest,
            applied_principal_cents: applied_principal,
            closing_unpaid_interest_cents: unpaid_interest,
            closing_principal_cents: principal,
            effective_rate_bps: eff_rate,
            shortfall_carried: unpaid_interest > 0,
        });
    }

    // Accrue trailing interest from last payment to `as_of` if `as_of > last_date`
    let mut trailing_interest = 0i64;
    if as_of > last_date && principal > 0 {
        let (accrued, _) = accrue_across_rates(
            principal,
            last_date,
            as_of,
            input.annual_rate_bps,
            &rates,
            input.convention,
            input.rounding_mode,
        )?;
        trailing_interest = accrued;
        total_accrued_interest = checked_add_i64(total_accrued_interest, accrued, "totalAccruedInterestCents")?;
    }

    let ending_unpaid = checked_add_i64(unpaid_interest, trailing_interest, "endingUnpaidInterestCents")?;
    let payoff_as_of_cents = checked_add_i64(principal, ending_unpaid, "payoffAsOfCents")?;
    Ok(DsiReport {
        start_date: start.to_iso(),
        as_of: as_of.to_iso(),
        convention: input.convention,
        rounding_mode: input.rounding_mode,
        total_accrued_interest_cents: total_accrued_interest,
        total_paid_interest_cents: total_paid_interest,
        total_paid_principal_cents: total_paid_principal,
        ending_unpaid_interest_cents: ending_unpaid,
        ending_principal_cents: principal,
        payoff_as_of_cents,
        steps,
    })
}

// ---------------------------------------------------------------------------
// Three-View DSI Re-Amortization
// View 1: Standard/Original Amortization
// View 2: DSI Actual View (Historical)
// View 3: DSI Re-Amortized View (Historical + Delinquent Carry + Re-projected Future)
// ---------------------------------------------------------------------------

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DsiReamortInput {
    pub start_date: String,
    pub as_of_date: String,
    pub principal_cents: i64,
    pub annual_rate_bps: i64,
    pub term_months: u32,
    pub convention: DayCountConvention,
    pub rounding_mode: RoundingMode,
    #[serde(default)]
    pub rate_changes: Vec<DsiRateSegment>,
    #[serde(default)]
    pub payments: Vec<DsiReceipt>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DsiThreeViewRow {
    pub term: u32,
    pub period_start: String,
    pub due_date: String,
    // View 1: Original scheduled amortization
    pub orig_start_balance_cents: i64,
    pub orig_interest_cents: i64,
    pub orig_principal_cents: i64,
    pub orig_payment_cents: i64,
    pub orig_end_balance_cents: i64,
    // View 2: Actual DSI history (None if no payment applied to this term)
    pub actual_start_balance_cents: Option<i64>,
    pub actual_interest_cents: Option<i64>,
    pub actual_principal_cents: Option<i64>,
    pub actual_end_balance_cents: Option<i64>,
    pub actual_dsi_days: Option<i64>,
    pub last_payment_date: Option<String>,
    // View 3: DSI Re-amortized view
    pub re_amortized_start_balance_cents: i64,
    pub re_amortized_interest_cents: i64,
    pub re_amortized_principal_cents: i64,
    pub re_amortized_total_payment_cents: i64,
    pub re_amortized_end_balance_cents: i64,
    pub re_amortized_dsi_days: i64,
    pub re_amortized_per_diem_micro_cents: i64,
    pub is_current_active_term: bool,
    pub is_delinquent: bool,
    /// PAID | PARTIAL | DELINQUENT | CURRENT | FUTURE
    pub term_status: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DsiReamortReport {
    pub start_date: String,
    pub as_of_date: String,
    pub convention: DayCountConvention,
    pub rounding_mode: RoundingMode,
    pub current_active_term: Option<u32>,
    pub delinquent_term_count: usize,
    pub paid_term_count: usize,
    pub ending_unpaid_interest_cents: i64,
    pub original_total_interest_cents: i64,
    pub re_amortized_total_interest_cents: i64,
    pub interest_delta_cents: i64,
    pub rows: Vec<DsiThreeViewRow>,
}

/// Evaluate all three DSI amortization views (Original, DSI Actual, DSI Re-Amortized).
pub fn evaluate_dsi_three_view(input: &DsiReamortInput) -> Result<DsiReamortReport, String> {
    let start = Ymd::parse(&input.start_date)
        .ok_or_else(|| format!("Invalid startDate: {}", input.start_date))?;
    let as_of = Ymd::parse(&input.as_of_date)
        .ok_or_else(|| format!("Invalid asOfDate: {}", input.as_of_date))?;
    if !(1..=MAX_MONETARY_CENTS).contains(&input.principal_cents) {
        return Err(format!("principalCents must be 1..{}", MAX_MONETARY_CENTS));
    }
    if !(0..=100_000).contains(&input.annual_rate_bps) {
        return Err("annualRateBps must be 0..100000".into());
    }
    if input.term_months == 0 || input.term_months > 360 {
        return Err("termMonths must be 1..360".into());
    }

    let mut rates: Vec<(Ymd, i64)> = Vec::new();
    for rc in &input.rate_changes {
        let d = Ymd::parse(&rc.effective_date)
            .ok_or_else(|| format!("Invalid rate change date: {}", rc.effective_date))?;
        if !(0..=100_000).contains(&rc.annual_rate_bps) {
            return Err("Rate change annualRateBps must be 0..100000".into());
        }
        rates.push((d, rc.annual_rate_bps));
    }
    rates.sort_by_key(|(d, _)| *d);

    let mut receipts: Vec<(Ymd, usize, &DsiReceipt)> = Vec::new();
    for (idx, p) in input.payments.iter().enumerate() {
        let d = Ymd::parse(&p.date).ok_or_else(|| format!("Invalid payment date for {}", p.id))?;
        if d < start {
            return Err(format!("Payment {} precedes startDate", p.id));
        }
        if !(1..=MAX_MONETARY_CENTS).contains(&p.amount_cents) {
            return Err(format!(
                "Payment {} amount must be 1..{}",
                p.id, MAX_MONETARY_CENTS
            ));
        }
        if d <= as_of {
            receipts.push((d, idx, p));
        }
    }
    receipts.sort_by_key(|(d, idx, _)| (*d, *idx));

    // Build period boundaries
    let mut periods: Vec<(u32, Ymd, Ymd)> = Vec::with_capacity(input.term_months as usize);
    let mut ps = start;
    for t in 1..=input.term_months {
        let due = start
            .try_add_months(t as i32, Some(start.day))
            .filter(|d| (0..=9999).contains(&d.year))
            .ok_or_else(|| format!("Schedule due date at term {} exceeds supported 4-digit ISO year range 0000..=9999", t))?;
        periods.push((t, ps, due));
        ps = due;
    }

    // Identify current active term based on as_of date
    let current_active_term: Option<u32> = if as_of < start {
        None
    } else if as_of > periods.last().unwrap().2 {
        Some(input.term_months)
    } else {
        periods
            .iter()
            .find(|(_, p_start, p_end)| as_of >= *p_start && as_of <= *p_end)
            .map(|(t, _, _)| *t)
            .or(Some(1))
    };

    // View 1: Original scheduled amortization
    let orig_pmt =
        crate::fixed_monthly::level_payment_cents(input.principal_cents, input.annual_rate_bps, input.term_months);
    let mut orig_bal = input.principal_cents;
    let mut orig_rows: Vec<(i64, i64, i64, i64, i64)> = Vec::with_capacity(periods.len());
    for &(t, p_start, p_end) in &periods {
        let (interest, _) = accrue_across_rates(
            orig_bal,
            p_start,
            p_end,
            input.annual_rate_bps,
            &rates,
            input.convention,
            input.rounding_mode,
        )?;
        let prin = if t == input.term_months {
            orig_bal
        } else {
            (orig_pmt - interest).max(0).min(orig_bal)
        };
        let end_b = (orig_bal - prin).max(0);
        let orig_total_pmt = checked_add_i64(interest, prin, "origPaymentCents")?;
        orig_rows.push((orig_bal, interest, prin, orig_total_pmt, end_b));
        orig_bal = end_b;
    }

    // View 2: Actual DSI history allocated FIFO to the oldest unpaid term (Issue #16)
    // and accruing day-by-day between every individual receipt (matching replay_dsi_loan).
    struct ActualTermAccum {
        opening_bal: i64,
        paid_int: i64,
        paid_prin: i64,
        end_bal: i64,
        days: i64,
        last_pay_date: Ymd,
        eff_rate: i64,
        total_paid: i64,
        end_unpaid_int: i64,
    }
    let mut actual_per_term: Vec<Option<ActualTermAccum>> = (0..periods.len()).map(|_| None).collect();
    let mut act_bal = input.principal_cents;
    let mut act_unpaid_int = 0i64;
    let mut prev_pay_date = start;
    let mut fifo_term_idx: usize = 0;

    // Record chronological receipt timeline `(pay_date, bal_after)` for exact per-period day-by-day accrual
    let mut receipt_bal_timeline: Vec<(Ymd, i64)> = Vec::with_capacity(receipts.len());
    for (pay_date, _, p) in &receipts {
        let opening = act_bal;
        let days = days_between_convention(prev_pay_date, *pay_date, input.convention);
        let (accrued, act_eff_rate) = accrue_across_rates(
            act_bal,
            prev_pay_date,
            *pay_date,
            input.annual_rate_bps,
            &rates,
            input.convention,
            input.rounding_mode,
        )?;
        let int_due = checked_add_i64(act_unpaid_int, accrued, "actualInterestDueCents")?;
        let paid_int = p.amount_cents.min(int_due);
        act_unpaid_int = int_due - paid_int;
        let paid_prin = (p.amount_cents - paid_int).min(act_bal);
        act_bal = (act_bal - paid_prin).max(0);
        prev_pay_date = *pay_date;
        receipt_bal_timeline.push((*pay_date, act_bal));

        // Allocate receipt cash FIFO across oldest unpaid terms (so late/catch-up payments satisfy oldest terms first)
        let mut rem_cash = p.amount_cents;
        let mut rem_int = paid_int;
        let mut rem_prin = paid_prin;
        let mut rem_days = days;
        let mut first_slice = true;
        let mut bal_cursor = opening;

        while rem_cash > 0 || first_slice {
            first_slice = false;
            let idx = fifo_term_idx.min(periods.len() - 1);
            let o_pmt = orig_rows[idx].3;
            let already_paid = actual_per_term[idx].as_ref().map(|e| e.total_paid).unwrap_or(0);
            let need = (o_pmt - already_paid).max(0);
            let is_last_term = idx + 1 >= periods.len();

            // Give this term what it still needs (or all remaining cash if this is the last term or insufficient to finish)
            let alloc_cash = if is_last_term || need == 0 || rem_cash <= need {
                rem_cash
            } else {
                need
            };
            let alloc_int = rem_int.min(alloc_cash);
            let alloc_prin = rem_prin.min(alloc_cash - alloc_int);
            rem_int -= alloc_int;
            rem_prin -= alloc_prin;
            rem_cash -= alloc_cash;
            bal_cursor = (bal_cursor - alloc_prin).max(0);
            let slice_end_bal = if rem_cash == 0 { act_bal } else { bal_cursor };
            let slice_unpaid_int = if rem_cash == 0 { act_unpaid_int } else { 0 };
            let slice_days = rem_days;
            rem_days = 0;

            match &mut actual_per_term[idx] {
                Some(entry) => {
                    entry.paid_int = checked_add_i64(entry.paid_int, alloc_int, "actualInterestCents")?;
                    entry.paid_prin = checked_add_i64(entry.paid_prin, alloc_prin, "actualPrincipalCents")?;
                    entry.end_bal = slice_end_bal;
                    entry.days = checked_add_i64(entry.days, slice_days, "actualDsiDays")?;
                    entry.last_pay_date = *pay_date;
                    entry.eff_rate = act_eff_rate;
                    entry.total_paid = checked_add_i64(entry.total_paid, alloc_cash, "actualTotalPaidCents")?;
                    entry.end_unpaid_int = slice_unpaid_int;
                }
                None => {
                    actual_per_term[idx] = Some(ActualTermAccum {
                        opening_bal: opening,
                        paid_int: alloc_int,
                        paid_prin: alloc_prin,
                        end_bal: slice_end_bal,
                        days: slice_days,
                        last_pay_date: *pay_date,
                        eff_rate: act_eff_rate,
                        total_paid: alloc_cash,
                        end_unpaid_int: slice_unpaid_int,
                    });
                }
            }

            let entry = actual_per_term[idx].as_ref().unwrap();
            let satisfied = entry.end_bal == 0 || (entry.end_unpaid_int == 0 && entry.total_paid >= o_pmt);
            if satisfied && fifo_term_idx + 1 < periods.len() {
                fifo_term_idx += 1;
            }
            if rem_cash == 0 {
                break;
            }
        }
    }

    // Trailing unpaid interest as of `as_of`
    let ending_unpaid_interest_cents = if as_of > prev_pay_date && act_bal > 0 {
        let (trail, _) = accrue_across_rates(
            act_bal,
            prev_pay_date,
            as_of,
            input.annual_rate_bps,
            &rates,
            input.convention,
            input.rounding_mode,
        )?;
        checked_add_i64(act_unpaid_int, trail, "endingUnpaidInterestCents")?
    } else {
        act_unpaid_int
    };

    // View 3: DSI Re-Amortized View
    let mut rows = Vec::with_capacity(periods.len());
    let mut re_bal = input.principal_cents;
    let mut last_pay_anchor: Option<Ymd> = None;
    let mut used_extended_first_unpaid = false;
    let mut re_future_pmt: Option<i64> = None;
    let mut delinquent_term_count = 0usize;
    let mut paid_term_count = 0usize;

    let active_t = current_active_term.unwrap_or(0);

    for (idx, &(t, p_start, p_end)) in periods.iter().enumerate() {
        let (o_start, o_int, o_prin, o_pmt, o_end) = orig_rows[idx];
        let is_current = current_active_term == Some(t);
        let actual_opt = actual_per_term[idx].as_ref();

        let (re_start, re_int, re_prin, re_end, re_days, is_delinquent, status, row_eff_rate, per_diem_date) =
            if let Some(acc_row) = actual_opt {
                let a_start = acc_row.opening_bal;
                let a_int = acc_row.paid_int;
                let a_prin = acc_row.paid_prin;
                let a_end = acc_row.end_bal;
                let a_days = acc_row.days;
                let a_date = acc_row.last_pay_date;
                let a_rate = acc_row.eff_rate;
                let a_total_paid = acc_row.total_paid;
                let a_unpaid_int = acc_row.end_unpaid_int;
                let is_full_paid = a_end == 0 || (a_unpaid_int == 0 && a_total_paid >= o_pmt);
                if is_full_paid {
                    paid_term_count += 1;
                    re_bal = a_end;
                    last_pay_anchor = Some(a_date);
                    used_extended_first_unpaid = false;
                    (a_start, a_int, a_prin, a_end, a_days, false, "PAID".to_string(), a_rate, a_date)
                } else {
                    // Partial payment: never mark PAID, and accrue day-by-day across every receipt
                    // landing inside this term's window [anchor_from, p_end) (zero double-counting across terms!).
                    let past_due = p_end < as_of && (active_t == 0 || t <= active_t);
                    if past_due {
                        delinquent_term_count += 1;
                    }
                    let anchor_from = if !used_extended_first_unpaid {
                        last_pay_anchor.unwrap_or(p_start)
                    } else {
                        p_start
                    };
                    let mut cur_date = anchor_from;
                    let mut cur_bal = a_start;
                    let mut full_term_int = 0i64;
                    let mut last_rate = a_rate;
                    for &(rd, r_bal) in &receipt_bal_timeline {
                        if rd <= anchor_from {
                            cur_bal = r_bal;
                            continue;
                        }
                        if rd >= p_end {
                            break;
                        }
                        if rd > cur_date && cur_bal > 0 {
                            let (seg_i, sr) = accrue_across_rates(
                                cur_bal,
                                cur_date,
                                rd,
                                input.annual_rate_bps,
                                &rates,
                                input.convention,
                                input.rounding_mode,
                            )?;
                            full_term_int =
                                checked_add_i64(full_term_int, seg_i, "partialTermInterestCents")?;
                            last_rate = sr;
                        }
                        cur_date = rd;
                        cur_bal = r_bal;
                    }
                    if p_end > cur_date && cur_bal > 0 {
                        let (tail_int, r2) = accrue_across_rates(
                            cur_bal,
                            cur_date,
                            p_end,
                            input.annual_rate_bps,
                            &rates,
                            input.convention,
                            input.rounding_mode,
                        )?;
                        full_term_int =
                            checked_add_i64(full_term_int, tail_int, "partialTermInterestCents")?;
                        last_rate = r2;
                    }
                    let dsi_days = days_between_convention(anchor_from, p_end, input.convention);
                    re_bal = cur_bal;
                    last_pay_anchor = None;
                    used_extended_first_unpaid = false;
                    let st = if past_due { "DELINQUENT" } else { "PARTIAL" };
                    (a_start, full_term_int, a_prin, cur_bal, dsi_days, past_due, st.to_string(), last_rate, p_end)
                }
            } else if p_end < as_of && (active_t == 0 || t <= active_t) {
                // Delinquent unpaid term: hold balance flat, zero principal reduction
                delinquent_term_count += 1;
                let (anchor_from, dsi_days) = if !used_extended_first_unpaid {
                    if let Some(lp) = last_pay_anchor {
                        used_extended_first_unpaid = true;
                        (lp, days_between_convention(lp, p_end, input.convention))
                    } else {
                        (p_start, days_between_convention(p_start, p_end, input.convention))
                    }
                } else {
                    (p_start, days_between_convention(p_start, p_end, input.convention))
                };
                let (interest, eff_rate) = accrue_across_rates(
                    re_bal,
                    anchor_from,
                    p_end,
                    input.annual_rate_bps,
                    &rates,
                    input.convention,
                    input.rounding_mode,
                )?;
                (re_bal, interest, 0, re_bal, dsi_days, true, "DELINQUENT".to_string(), eff_rate, p_end)
            } else {
                // Current (not yet past due) or future term: re-amortize remaining balance over remaining terms
                let rem_terms = input.term_months - t + 1;
                let (anchor_from, dsi_days) = if !used_extended_first_unpaid {
                    if let Some(lp) = last_pay_anchor {
                        used_extended_first_unpaid = true;
                        (lp, days_between_convention(lp, p_end, input.convention))
                    } else {
                        (p_start, days_between_convention(p_start, p_end, input.convention))
                    }
                } else {
                    (p_start, days_between_convention(p_start, p_end, input.convention))
                };
                let (interest, eff_rate) = accrue_across_rates(
                    re_bal,
                    anchor_from,
                    p_end,
                    input.annual_rate_bps,
                    &rates,
                    input.convention,
                    input.rounding_mode,
                )?;
                let pmt = *re_future_pmt.get_or_insert_with(|| {
                    if re_bal > 0 && rem_terms > 0 {
                        crate::fixed_monthly::level_payment_cents(re_bal, eff_rate, rem_terms)
                    } else {
                        0
                    }
                });
                let prin = if t == input.term_months {
                    re_bal
                } else {
                    (pmt - interest).max(0).min(re_bal)
                };
                let end_b = (re_bal - prin).max(0);
                let st = if is_current { "CURRENT" } else { "FUTURE" };
                let s_bal = re_bal;
                re_bal = end_b;
                (s_bal, interest, prin, end_b, dsi_days, false, st.to_string(), eff_rate, p_end)
            };

        // True micro-cents (1 cent = 1,000,000 µ¢) matching calendar::calculate_payoff_quote:
        // half-even rounding, active effective period rate, and leap-year-aware basis for ACTUAL_ACTUAL/THIRTY_ACTUAL.
        let basis_days: i128 = match input.convention {
            DayCountConvention::ActualActual | DayCountConvention::ThirtyActual => {
                crate::date::days_in_year(per_diem_date.year) as i128
            }
            DayCountConvention::Actual365 => 365,
            DayCountConvention::Actual360
            | DayCountConvention::Thirty360
            | DayCountConvention::Thirty360Us => 360,
        };
        let per_diem_num = (re_start as i128)
            .checked_mul(row_eff_rate as i128)
            .and_then(|v| v.checked_mul(1_000_000))
            .ok_or_else(|| "reAmortizedPerDiemMicroCents overflow".to_string())?;
        let per_diem_micro = i128_to_i64_checked(
            crate::rounding::round_rational(per_diem_num, 10_000 * basis_days, RoundingMode::RoundHalfEven),
            "reAmortizedPerDiemMicroCents",
        )?;
        let re_total_payment = checked_add_i64(re_int, re_prin, "reAmortizedTotalPaymentCents")?;

        rows.push(DsiThreeViewRow {
            term: t,
            period_start: p_start.to_iso(),
            due_date: p_end.to_iso(),
            orig_start_balance_cents: o_start,
            orig_interest_cents: o_int,
            orig_principal_cents: o_prin,
            orig_payment_cents: o_pmt,
            orig_end_balance_cents: o_end,
            actual_start_balance_cents: actual_opt.map(|a| a.opening_bal),
            actual_interest_cents: actual_opt.map(|a| a.paid_int),
            actual_principal_cents: actual_opt.map(|a| a.paid_prin),
            actual_end_balance_cents: actual_opt.map(|a| a.end_bal),
            actual_dsi_days: actual_opt.map(|a| a.days),
            last_payment_date: actual_opt.map(|a| a.last_pay_date.to_iso()),
            re_amortized_start_balance_cents: re_start,
            re_amortized_interest_cents: re_int,
            re_amortized_principal_cents: re_prin,
            re_amortized_total_payment_cents: re_total_payment,
            re_amortized_end_balance_cents: re_end,
            re_amortized_dsi_days: re_days,
            re_amortized_per_diem_micro_cents: per_diem_micro,
            is_current_active_term: is_current,
            is_delinquent,
            term_status: status,
        });
    }

    let mut original_total_interest_cents = 0i64;
    let mut re_amortized_total_interest_cents = 0i64;
    for r in &rows {
        original_total_interest_cents =
            checked_add_i64(original_total_interest_cents, r.orig_interest_cents, "originalTotalInterestCents")?;
        re_amortized_total_interest_cents = checked_add_i64(
            re_amortized_total_interest_cents,
            r.re_amortized_interest_cents,
            "reAmortizedTotalInterestCents",
        )?;
    }
    let interest_delta_cents = checked_sub_i64(
        re_amortized_total_interest_cents,
        original_total_interest_cents,
        "interestDeltaCents",
    )?;

    Ok(DsiReamortReport {
        start_date: start.to_iso(),
        as_of_date: as_of.to_iso(),
        convention: input.convention,
        rounding_mode: input.rounding_mode,
        current_active_term,
        delinquent_term_count,
        paid_term_count,
        ending_unpaid_interest_cents,
        original_total_interest_cents,
        re_amortized_total_interest_cents,
        interest_delta_cents,
        rows,
    })
}
