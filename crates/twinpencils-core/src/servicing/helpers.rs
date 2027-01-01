use super::engine::evaluate_servicing_loan_inner;
use super::late_fees::{date_opt_in_window, date_str_in_window};
use super::types::*;
use crate::calendar::{year_fraction_with_anchor, DayCountConvention};
use crate::date::Ymd;
use crate::dsi::{accrue_across_rates_and_anchors, AccrualStretchLine, DsiInterestRoundingRule};
use crate::rounding::{round_rational, RoundingMode};
use crate::{checked_add_i64, checked_sub_i64, i128_to_i64_checked, MAX_MONETARY_CENTS};
use std::collections::{BTreeMap, HashMap, HashSet};

/// Advance one due date from `last` honoring monthly anchor day or semi-monthly `[d1, d2]` pair (#85, #91).
pub(crate) fn next_due_date_after(
    last: Ymd,
    freq: PaymentFrequency,
    monthly_anchor: u8,
    sm_pair: [u8; 2],
) -> Ymd {
    match freq {
        PaymentFrequency::Monthly => last.add_months(1, Some(monthly_anchor)),
        PaymentFrequency::SemiMonthly => PaymentFrequency::next_semi_monthly_on_pair(last, sm_pair, false),
        PaymentFrequency::BiWeekly => last.add_days(14),
        PaymentFrequency::Weekly => last.add_days(7),
    }
}

/// The due date before `due`: `next_due_date_after` in reverse (#373).
/// Returns `None` if stepping back leaves the supported 4-digit ISO year range `0000..=9999`.
pub(super) fn due_date_before(
    due: Ymd,
    freq: PaymentFrequency,
    monthly_anchor: u8,
    sm_pair: [u8; 2],
) -> Option<Ymd> {
    let sub_days = |k: i64| -> Option<Ymd> {
        Ymd::try_from_epoch_days(due.to_epoch_days().checked_sub(k)?)
            .filter(|&d| d < due && d.year >= 0)
    };
    match freq {
        PaymentFrequency::Monthly => due
            .try_add_months(-1, Some(monthly_anchor))
            .filter(|&d| d < due && d.year >= 0),
        PaymentFrequency::SemiMonthly => (1..=31)
            .filter_map(sub_days)
            .find(|&d| {
                PaymentFrequency::next_semi_monthly_on_pair(d, sm_pair, false) == due
                    && next_is_on_pair(d, sm_pair)
            })
            .or_else(|| sub_days(15)),
        PaymentFrequency::BiWeekly => sub_days(14),
        PaymentFrequency::Weekly => sub_days(7),
    }
}

fn next_is_on_pair(d: Ymd, sm_pair: [u8; 2]) -> bool {
    let last = crate::date::days_in_month(d.year, d.month);
    sm_pair.iter().any(|&day| d.day == day.min(last))
}

/// Format the two nearest scheduled due dates to `target` for actionable error messages (#102).
pub(super) fn nearest_due_dates_hint(target: Ymd, due_dates: &[Ymd]) -> String {
    if due_dates.is_empty() {
        return "none".to_string();
    }
    let mut pairs: Vec<(i64, Ymd)> = due_dates
        .iter()
        .map(|&d| (d.days_between(target).abs(), d))
        .collect();
    pairs.sort_by_key(|&(dist, d)| (dist, d));
    pairs.dedup_by_key(|p| p.1);
    pairs
        .into_iter()
        .take(2)
        .map(|(_, d)| d.to_iso())
        .collect::<Vec<_>>()
        .join(", ")
}

/// Moves the due date at `pos` to `new_due`; subsequent dates follow from there (#191).
pub(super) fn move_due_dates(dues: &mut [Ymd], pos: usize, new_due: Ymd, freq: PaymentFrequency, anchor: u8, pair: [u8; 2]) {
    if pos >= dues.len() {
        return;
    }
    dues[pos] = new_due;
    for k in (pos + 1)..dues.len() {
        dues[k] = match (k - pos) as u32 {
            step if freq == PaymentFrequency::Monthly => new_due.add_months(step as i32, Some(anchor)),
            _ => next_due_date_after(dues[k - 1], freq, anchor, pair),
        };
    }
}

/// The error for a change to a bill that the schedule does not have (#191).
pub(super) fn not_a_due_date(kind: &str, id: &str, target: Ymd, due_dates: &[Ymd]) -> String {
    format!(
        "{} '{}' dueDate {} is not a scheduled due date of this loan (nearest due dates: {})",
        kind,
        id,
        target,
        nearest_due_dates_hint(target, due_dates)
    )
}

/// Validate that all non-empty IDs in a list are unique (#102).
pub(super) fn validate_unique_ids<'a>(ids: impl IntoIterator<Item = &'a str>, list_name: &str) -> Result<(), String> {
    let mut seen: HashSet<&'a str> = HashSet::new();
    for id in ids {
        if !id.is_empty() && !seen.insert(id) {
            return Err(format!(
                "Duplicate id '{}' in {} (each item in {} must have a unique id)",
                id, list_name, list_name
            ));
        }
    }
    Ok(())
}

/// Effective unpaid tolerance in cents for a bill under Rule `L-1`.
/// When `delinquency_threshold_pct_bps` is set (e.g., `9000` = 90% paid satisfies the bill),
/// returns `floor(bill_total_due_cents * (10_000 - pct_bps) / 10_000)`.
/// Otherwise returns `delinquency_threshold_cents`.
pub(crate) fn bill_delinquency_limit_cents(
    delinquency_threshold_cents: i64,
    delinquency_threshold_pct_bps: Option<i64>,
    bill_total_due_cents: i64,
) -> i64 {
    if let Some(pct_bps) = delinquency_threshold_pct_bps {
        let clamped_pct = pct_bps.clamp(0, 10_000) as i128;
        let due = bill_total_due_cents.max(0) as i128;
        ((due * (10_000 - clamped_pct)) / 10_000) as i64
    } else {
        delinquency_threshold_cents
    }
}

/// Returns the original contractual `totalDueCents` used as the Rule `L-1` percentage threshold
/// base, preserving the pre-partial-payment base across mid-life handoffs (#259).
pub(crate) fn bill_pct_rule_base(
    bill: &ServicingBill,
    opening: Option<&ServicingOpeningState>,
) -> i64 {
    opening
        .and_then(|op| {
            op.unpaid_bills
                .iter()
                .find(|ub| ub.due_date == bill.due_date)
                .and_then(|ub| ub.original_total_due_cents)
        })
        .unwrap_or(bill.total_due_cents)
        .max(bill.total_due_cents)
        .max(0)
}

/// Rule `L-1` (90% rule, 65 FR 36903): what each bill still needs for days-past-due and late-fee checks
/// when a single payment of at least `pct_bps` of a bill counts as a full payment.
/// Walks deposits in deterministic `(effective_date, deposit_id)` order and fills bills in due order;
/// non-slice credits (handoff opening credits, forgiveness, late-fee credits) are accounted for first.
/// A payment covering at least `pct_bps` of the first unpaid bill it reaches (inside the loop, so a
/// single lump sum covering Bill k + >=90% of Bill k+1 satisfies Bill k+1 too) is counted as clearing
/// that bill's status remaining without altering cash owed or payoff balances.
pub(crate) fn pct_rule_status_remaining(
    bills: &[ServicingBill],
    pct_bps: i64,
    opening: Option<&ServicingOpeningState>,
    post_maturity_interest_cents: i64,
    base_last_total_due: Option<i64>,
) -> Vec<i64> {
    let last_nz = bills.iter().rposition(|b| b.total_due_cents > 0);
    let pmi = post_maturity_interest_cents.max(0);
    let last_base = last_nz.map(|li| {
        base_last_total_due
            .unwrap_or_else(|| bill_pct_rule_base(&bills[li], opening).saturating_sub(pmi))
            .max(0)
    });
    // One payment made in two parts on one day counts like one payment, so add up each day's money (#297).
    let mut paid_by_day: BTreeMap<String, i64> = BTreeMap::new();
    for b in bills {
        for s in &b.payments {
            let day = paid_by_day.entry(s.effective_date.clone()).or_insert(0);
            *day = day.saturating_add(s.total_cents);
        }
    }
    let mut rem: Vec<i64> = bills
        .iter()
        .map(|b| {
            if opening.is_some_and(|op| {
                op.unpaid_bills
                    .iter()
                    .any(|ub| ub.due_date == b.due_date && ub.delinquency_satisfied == Some(true))
            }) {
                return 0;
            }
            // #367: What the bill still needed for this rule when the loan was handed over (its cash can be more).
            let needed = opening
                .and_then(|op| op.unpaid_bills.iter().find(|ub| ub.due_date == b.due_date))
                .and_then(|ub| ub.delinquency_remaining_cents);
            let full = b.total_due_cents.max(0);
            let tol_base = bill_pct_rule_base(b, opening);
            let slice_sum = b
                .payments
                .iter()
                .map(|s| s.total_cents)
                .fold(0i64, i64::saturating_add);
            let non_slice = full
                .saturating_sub(b.remaining_due_cents.max(0))
                .saturating_sub(slice_sum)
                .max(0);
            let init = needed.unwrap_or(full).min(full).saturating_sub(non_slice).max(0);
            let tol = bill_delinquency_limit_cents(0, Some(pct_bps), tol_base);
            if non_slice > 0 && init <= tol {
                0
            } else {
                init
            }
        })
        .collect();
    if let Some(mut carry) = opening
        .and_then(|op| op.delinquency_paid_ahead_cents)
        .filter(|&v| v > 0)
    {
        let op_as_of = opening.and_then(|op| Ymd::parse(&op.as_of));
        let start_j = op_as_of
            .and_then(|as_of| {
                bills
                    .iter()
                    .position(|b| Ymd::parse(&b.due_date).is_some_and(|d| d > as_of))
            })
            .unwrap_or(0);
        for rem_slot in rem.iter_mut().skip(start_j) {
            if carry <= 0 {
                break;
            }
            let take = carry.min(*rem_slot);
            *rem_slot -= take;
            carry -= take;
        }
    }
    let mut k = 0usize;
    for paid in paid_by_day.into_values() {
        let mut credit = paid.max(0);
        while credit > 0 {
            while k < rem.len() && rem[k] == 0 {
                k += 1;
            }
            if k >= rem.len() {
                break;
            }
            let full = if Some(k) == last_nz {
                last_base.unwrap_or(0)
            } else {
                bill_pct_rule_base(&bills[k], opening)
            };
            let tol = bill_delinquency_limit_cents(0, Some(pct_bps), full);
            let eff_need = if Some(k) == last_nz {
                rem[k].saturating_sub(pmi)
            } else {
                rem[k]
            };
            if credit < rem[k] && (credit >= eff_need || credit >= full.saturating_sub(tol)) {
                credit = rem[k];
            }
            let take = credit.min(rem[k]);
            rem[k] -= take;
            credit -= take;
            if rem[k] == 0 {
                k += 1;
            }
        }
    }
    // #316: The walk above fills bills oldest first. The bills themselves can be paid in another
    // order: a refund reopens an earlier bill, and `LIFO` pays the newest one first. Then the walk
    // moves the open amount to a bill that is paid, and it would count on neither. Only what the
    // rule forgives comes off the open bills (oldest first).
    let owed: Vec<i64> = bills.iter().map(|b| b.remaining_due_cents.max(0)).collect();
    let sum = |v: &[i64]| v.iter().copied().fold(0i64, i64::saturating_add);
    if rem.iter().zip(&owed).any(|(r, o)| r > o) {
        let mut forgiven = sum(&owed).saturating_sub(sum(&rem)).max(0);
        for (r, o) in rem.iter_mut().zip(&owed) {
            let off = forgiven.min(*o);
            *r = o - off;
            forgiven -= off;
        }
    }
    // #240 & #241.1: A payment of at least `pct_bps` counts as full for an installment, but the
    // last non-zero bill has no later bill to pass shortfalls on to: it counts as satisfied only
    // while what the loan owed at maturity (excluding post-maturity interest growth) is within
    // that bill's contractual tolerance.
    if let Some(last) = last_nz {
        let raw_owed = bills
            .iter()
            .map(|b| b.remaining_due_cents.max(0))
            .fold(0i64, i64::saturating_add);
        let owed_at_mat = raw_owed.saturating_sub(pmi).max(0);
        let tol = bill_delinquency_limit_cents(0, Some(pct_bps), last_base.unwrap_or(0));
        let opening_sat = opening.is_some_and(|op| {
            let last_sat = op.unpaid_bills.iter().any(|ub| {
                ub.due_date == bills[last].due_date && ub.delinquency_satisfied == Some(true)
            });
            let all_sat = !op.unpaid_bills.is_empty()
                && op
                    .unpaid_bills
                    .iter()
                    .all(|ub| ub.delinquency_satisfied == Some(true));
            let sat_sum: i64 = op
                .unpaid_bills
                .iter()
                .filter(|ub| ub.delinquency_satisfied == Some(true))
                .map(|ub| ub.remaining_cents.max(0))
                .fold(0i64, i64::saturating_add);
            last_sat && all_sat && owed_at_mat <= sat_sum
        });
        if !opening_sat && owed_at_mat > tol {
            rem[last] = rem[last].max(owed_at_mat);
        }
    }
    rem
}

/// What bill `idx` still needs for past-due and late-fee checks: its remaining amount, or less when
/// Rule `L-1` (`pct_bps`) counted one of its payments as a full payment.
pub(crate) fn status_remaining_of(
    bills: &[ServicingBill],
    idx: usize,
    pct_bps: Option<i64>,
    opening: Option<&ServicingOpeningState>,
    post_maturity_interest_cents: i64,
    base_last_total_due: Option<i64>,
) -> i64 {
    let rem = bills.get(idx).map_or(0, |b| b.remaining_due_cents);
    match pct_bps {
        Some(p) => {
            let last_nz = bills.iter().rposition(|b| b.total_due_cents > 0);
            let v = pct_rule_status_remaining(
                bills,
                p,
                opening,
                post_maturity_interest_cents,
                base_last_total_due,
            )
            .get(idx)
            .copied()
            .unwrap_or(rem);
            if Some(idx) == last_nz { v } else { v.min(rem) }
        }
        None => rem,
    }
}

/// True iff a deposit's return is both known by `as_known_on` and effective on or before `snapshot` (#84).
pub(crate) fn deposit_returned_as_of(
    dep: &ServicingDeposit,
    snapshot: Ymd,
    as_known_on: Option<Ymd>,
) -> Result<bool, String> {
    let Some(rd_str) = dep.returned_date.as_deref().filter(|s| !s.trim().is_empty()) else {
        return Ok(false);
    };
    let rd = Ymd::parse(rd_str)
        .ok_or_else(|| format!("Invalid returnedDate on deposit {}: {}", dep.id, rd_str))?;
    let return_known = match dep.return_entered_date.as_deref().filter(|s| !s.trim().is_empty()) {
        Some(red_str) => {
            let red = Ymd::parse(red_str).ok_or_else(|| {
                format!("Invalid returnEnteredDate on deposit {}: {}", dep.id, red_str)
            })?;
            as_known_on.is_none_or(|c| red <= c)
        }
        None => as_known_on.is_none_or(|c| rd <= c),
    };
    Ok(return_known && snapshot >= rd)
}

/// Extract a best-effort field path from a JSON object when `serde_json::from_value` fails (#103).
pub fn diagnose_json_value_error<T: serde::de::DeserializeOwned>(
    val: &serde_json::Value,
    prefix: &str,
) -> Result<T, String> {
    match serde_json::from_value::<T>(val.clone()) {
        Ok(parsed) => Ok(parsed),
        Err(top_err) => {
            let err_msg = top_err.to_string();
            let mut hint_path: Option<String> = None;
            if let Some(obj) = val.as_object() {
                // Probe common ServicingLoanInput / LoanCase nested arrays & objects to pin down exact path
                type JsonProbe = (&'static str, fn(&serde_json::Value) -> Result<(), String>);
                let probes: &[JsonProbe] = &[
                    ("deposits", |v| serde_json::from_value::<ServicingDeposit>(v.clone()).map(|_| ()).map_err(|e| e.to_string())),
                    ("fees", |v| serde_json::from_value::<ServicingDatedFee>(v.clone()).map(|_| ()).map_err(|e| e.to_string())),
                    ("changes", |v| serde_json::from_value::<ServicingChange>(v.clone()).map(|_| ()).map_err(|e| e.to_string())),
                    ("interestAdjustments", |v| serde_json::from_value::<ServicingInterestAdjustment>(v.clone()).map(|_| ()).map_err(|e| e.to_string())),
                    ("balanceModifications", |v| serde_json::from_value::<ServicingBalanceMod>(v.clone()).map(|_| ()).map_err(|e| e.to_string())),
                    ("rateOverrides", |v| serde_json::from_value::<ServicingRateOverride>(v.clone()).map(|_| ()).map_err(|e| e.to_string())),
                    ("paymentOverrides", |v| serde_json::from_value::<ServicingPaymentOverride>(v.clone()).map(|_| ()).map_err(|e| e.to_string())),
                    ("dueDateOverrides", |v| serde_json::from_value::<ServicingDueDateOverride>(v.clone()).map(|_| ()).map_err(|e| e.to_string())),
                    ("perTermFees", |v| serde_json::from_value::<ServicingFeeItem>(v.clone()).map(|_| ()).map_err(|e| e.to_string())),
                ];
                for &(key, check_fn) in probes {
                    if let Some(arr) = obj.get(key).and_then(|v| v.as_array()) {
                        for (idx, elem) in arr.iter().enumerate() {
                            if let Err(sub_e) = check_fn(elem) {
                                hint_path = Some(format!("{}[{}]: {}", key, idx, sub_e));
                                break;
                            }
                        }
                        if hint_path.is_some() {
                            break;
                        }
                    }
                }
                if hint_path.is_none() {
                    if let Some(op_v) = obj.get("opening") {
                        if !op_v.is_null() {
                            if let Err(sub_e) = serde_json::from_value::<ServicingOpeningState>(op_v.clone()) {
                                hint_path = Some(format!("opening: {}", sub_e));
                            }
                        }
                    }
                }
                if hint_path.is_none() {
                    if let Some(lf_v) = obj.get("lateFeeRule") {
                        if !lf_v.is_null() {
                            if let Err(sub_e) = serde_json::from_value::<ServicingLateFeeRule>(lf_v.clone()) {
                                hint_path = Some(format!("lateFeeRule: {}", sub_e));
                            }
                        }
                    }
                }
                // If error is a top-level invalid type, locate the specific key whose type doesn't match
                if hint_path.is_none() && err_msg.contains("invalid type:") {
                    let expected_num_fields = [
                        "principalCents",
                        "annualRateBps",
                        "annualRatePct",
                        "termMonths",
                        "termExtensionMonths",
                        "originationFeeCents",
                        "contractPaymentCents",
                        "interestOnlyPeriods",
                        "balloonPaymentCents",
                        "rateFloorBps",
                        "rateCapBps",
                        "preBillDays",
                        "smallBalanceCents",
                        "delinquencyThresholdCents",
                        "earlyPaymentWindowDays",
                        "dueDay",
                    ];
                    for k in expected_num_fields {
                        if let Some(v) = obj.get(k) {
                            if !v.is_null() && !v.is_number() {
                                hint_path = Some(format!("{}: {}", k, err_msg));
                                break;
                            }
                        }
                    }
                }
            }
            let detail = hint_path.unwrap_or(err_msg);
            if prefix.is_empty() {
                Err(detail)
            } else {
                Err(format!("{}: {}", prefix, detail))
            }
        }
    }
}

pub(super) fn fmt_usd(cents: i64) -> String {
    let neg = cents < 0;
    let abs = cents.unsigned_abs();
    let d = abs / 100;
    let c = abs % 100;
    let ds = d.to_string();
    let mut rev = String::new();
    for (i, ch) in ds.chars().rev().enumerate() {
        if i > 0 && i % 3 == 0 {
            rev.push(',');
        }
        rev.push(ch);
    }
    let formatted: String = rev.chars().rev().collect();
    format!("{}${}.{:02}", if neg { "-" } else { "" }, formatted, c)
}

pub(super) fn periodic_level_payment_cents_exact(
    principal_cents: i64,
    rate_millionths: i64,
    periods: u32,
    freq: PaymentFrequency,
) -> i64 {
    if periods == 0 || principal_cents <= 0 {
        return 0;
    }
    if freq == PaymentFrequency::Monthly && periods <= 480 {
        if let Ok(pmt) = crate::fixed_monthly::try_level_payment_cents_millionths(
            principal_cents,
            rate_millionths,
            periods,
        ) {
            return pmt;
        }
    }
    if rate_millionths == 0 {
        return (principal_cents + periods as i64 - 1) / periods as i64;
    }
    let r = (rate_millionths as f64) / 1_000_000.0 / freq.periods_per_year();
    let n = periods as f64;
    let factor = (1.0 + r).powf(n);
    let pmt = if factor.is_finite() {
        (principal_cents as f64) * (r * factor) / (factor - 1.0)
    } else {
        (principal_cents as f64) * r
    };
    if !pmt.is_finite() || pmt < 0.0 || pmt > (i64::MAX as f64) {
        return 0;
    }
    pmt.round() as i64
}

/// Solve exact level payment in cents over real due dates using the single-pass annuity recurrence (#24, #98):
/// `g = prod_k (1 + r * f_k)`, `g_after_0 = prod_{k>=1} (1 + r * f_k)`, `a = sum_k prod_{j>k} (1 + r * f_j)`,
/// `pmt = round((P * g + U * g_after_0 - B) / a)`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn solve_level_payment_on_dates_with_unpaid_interest(
    principal_cents: i64,
    unpaid_interest_cents: i64,
    rate_millionths: i64,
    start: Ymd,
    due_dates: &[Ymd],
    conv: DayCountConvention,
    anchor_day: Option<u8>,
    periods_per_year: u32,
    balloon_cents: i64,
) -> i64 {
    if due_dates.is_empty() || principal_cents <= 0 {
        return 0;
    }
    let ui = unpaid_interest_cents.max(0);
    let amort_p = (principal_cents - balloon_cents).max(0);
    if rate_millionths == 0 {
        let n = due_dates.len() as i64;
        return (amort_p + ui + n - 1) / n;
    }
    let r = (rate_millionths as f64) / 1_000_000.0;
    let mut g = 1.0_f64;
    let mut g_after_0 = 1.0_f64;
    let mut a = 0.0_f64;
    let mut prev = start;
    for (idx, &due) in due_dates.iter().enumerate() {
        let (yf_n, yf_d) = year_fraction_with_anchor(prev, due, conv, anchor_day, periods_per_year);
        let q = 1.0 + r * (yf_n as f64) / (yf_d as f64);
        g *= q;
        if idx > 0 {
            g_after_0 *= q;
        }
        a = a * q + 1.0;
        prev = due;
    }
    if !g.is_finite() || !g_after_0.is_finite() || !a.is_finite() || a <= 0.0 {
        return 0;
    }
    let pmt = ((principal_cents as f64) * g + (ui as f64) * g_after_0 - (balloon_cents as f64)) / a;
    if !pmt.is_finite() || pmt < 0.0 || pmt > (i64::MAX as f64) {
        return 0;
    }
    pmt.round() as i64
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn solve_level_payment_on_dates(
    principal_cents: i64,
    rate_millionths: i64,
    start: Ymd,
    due_dates: &[Ymd],
    conv: DayCountConvention,
    anchor_day: Option<u8>,
    periods_per_year: u32,
    balloon_cents: i64,
) -> i64 {
    solve_level_payment_on_dates_with_unpaid_interest(
        principal_cents,
        0,
        rate_millionths,
        start,
        due_dates,
        conv,
        anchor_day,
        periods_per_year,
        balloon_cents,
    )
}

/// The parts a payment pays, in order: its own `applyTo`, or the loan's (#141, #142).
pub(crate) fn payment_order(input: &ServicingLoanInput, dep: &ServicingDeposit) -> Vec<String> {
    if !dep.apply_to.is_empty() {
        dep.apply_to.clone()
    } else if input.allocation_strategy == AllocationStrategy::CustomOrder && !input.custom_waterfall.is_empty() {
        input.custom_waterfall.clone()
    } else {
        vec!["FEES".into(), "INTEREST".into(), "PRINCIPAL".into()]
    }
}

/// The cash a payment needs before the last of the principal is paid: the principal, and the fees and interest its order
/// pays first. `None` when the payment doesn't pay principal at all (#141, #142).
pub(crate) fn cash_to_clear_principal<S: AsRef<str>>(
    order: &[S],
    fees: i64,
    interest: i64,
    principal: i64,
) -> Option<i64> {
    let at = order.iter().position(|b| b.as_ref() == "PRINCIPAL")?;
    let first: i64 = order[..at]
        .iter()
        .map(|b| if b.as_ref() == "FEES" { fees } else { interest.max(0) })
        .sum();
    principal.checked_add(first)
}

/// `MONTHLY_ON_BALANCE`, a payment shortly before the next due date while something is overdue (#149):
/// the cash that settles what was due until today. The rest is a payment for the next bill, as if it
/// came in on its own later that day. `None` when the payment doesn't pay interest before principal,
/// or leaves the bills' own fees open. Fees before principal are part of that cash, before or after the
/// interest; fees after principal are not (#317).
pub(crate) fn cash_to_catch_up<S: AsRef<str>>(
    order: &[S],
    fees: i64,
    fees_of_bills: i64,
    interest: i64,
    due_without_fees: i64,
    loan: &ServicingLoanInput,
) -> Option<i64> {
    let at = |part: &str| order.iter().position(|b| b.as_ref() == part);
    let (int_at, prin_at) = (at("INTEREST")?, at("PRINCIPAL")?);
    let pays_fees = at("FEES").is_some_and(|f| f < prin_at);
    if int_at > prin_at || !(pays_fees || loan.per_term_fees.is_empty()) {
        return None;
    }
    let (fees, fees_of_bills) = if pays_fees { (fees, fees_of_bills) } else { (0, 0) };
    let (interest, due) = (interest.max(0), due_without_fees.max(0));
    if loan.fees_count_toward_delinquency {
        fees.checked_add(interest.max(due))
    } else {
        // A late fee taken out of a payment does not leave the bill open (#48, #66).
        Some(fees.checked_add(interest)?.max(fees_of_bills.checked_add(due)?))
    }
}

/// `MONTHLY_ON_BALANCE`: how the balance moved on `day`, counted by days (below zero: principal paid).
pub(super) fn moved_by_days_on(history: &[(Ymd, i64, bool)], day: Ymd) -> i64 {
    history
        .iter()
        .filter(|m| m.2 && m.0 == day)
        .map(|m| m.1)
        .fold(0i64, i64::saturating_add)
}

/// Bills one payment may cover, oldest first. When extra money goes to principal, that is settled on the
/// payment date: the unpaid bills already open that day or, when none is open, the next one (#29).
pub(super) fn bills_covered(
    bills: &[ServicingBill],
    bill_dates: &[(Ymd, Ymd)],
    eff: Ymd,
    excess_to_principal: bool,
) -> Vec<usize> {
    let unpaid: Vec<usize> = (0..bills.len())
        .filter(|&i| bills[i].remaining_due_cents > 0)
        .collect();
    if !excess_to_principal {
        return unpaid;
    }
    let open: Vec<usize> = unpaid
        .iter()
        .copied()
        .filter(|&i| bill_dates[i].0 <= eff)
        .collect();
    if open.is_empty() {
        unpaid.into_iter().take(1).collect()
    } else {
        open
    }
}

/// A payment applied to fees alone could never have reached a bill, so its fee money fills no gap there (#48, #122).
pub(crate) fn fees_only(dep: &ServicingDeposit) -> bool {
    !dep.apply_to.is_empty() && dep.apply_to.iter().all(|b| b == "FEES")
}

pub(super) fn validate_bucket_list(buckets: &[String], field_name: &str) -> Result<(), String> {
    let mut seen = HashSet::new();
    for bucket in buckets {
        match bucket.as_str() {
            "FEES" | "INTEREST" | "PRINCIPAL" => {
                if !seen.insert(bucket.as_str()) {
                    return Err(format!(
                        "Duplicate {} bucket '{}'; each of FEES, INTEREST, PRINCIPAL may appear at most once",
                        field_name, bucket
                    ));
                }
            }
            _ => {
                return Err(format!(
                    "Invalid {} bucket '{}'; expected one of FEES, INTEREST, PRINCIPAL",
                    field_name, bucket
                ));
            }
        }
    }
    Ok(())
}

/// #366, #374: What a payment of `fee` on the bill's own fee asks beyond what the bill still asks:
/// the bill was paid before it opened, or a re-age or a new agreement dropped it. No later bill is short because of it.
pub(super) fn fee_beyond_bill(bill: &ServicingBill, fee: i64) -> i64 {
    fee.saturating_sub(bill.remaining_due_cents).max(0)
}

/// The part of a bill's own fee that was paid on top, once earlier payments and credits had covered the bill (#366, #374).
fn fee_on_top(bill: &ServicingBill, credits: i64) -> i64 {
    let mut before = credits.max(0);
    let mut on_top = 0i64;
    for p in &bill.payments {
        let fee = p.allocated_fees_cents.max(0);
        on_top = on_top.saturating_add(
            before
                .saturating_add(fee)
                .saturating_sub(bill.total_due_cents)
                .clamp(0, fee),
        );
        before = before.saturating_add(p.total_cents.max(0));
    }
    on_top
}

/// #359: Interest and principal paid so far on the bills due by `day`.
pub(super) fn paid_on_due_bills(bills: &[ServicingBill], bill_dates: &[(Ymd, Ymd)], day: Ymd) -> (i64, i64) {
    bills
        .iter()
        .zip(bill_dates.iter())
        .filter(|(_, &(_, due))| due <= day)
        .fold((0i64, 0i64), |(i, p), (b, _)| {
            (i.saturating_add(b.paid_interest_cents), p.saturating_add(b.paid_principal_cents))
        })
}

pub(super) fn event_known_on(entered_date: &Option<String>, as_known_on: Option<Ymd>) -> Result<bool, String> {
    let Some(cutoff) = as_known_on else {
        return Ok(true);
    };
    let Some(ed_str) = entered_date else {
        return Ok(true);
    };
    let ed = Ymd::parse(ed_str).ok_or_else(|| format!("Invalid enteredDate: {}", ed_str))?;
    Ok(ed <= cutoff)
}

#[derive(Clone, Debug)]
pub(super) struct DatedFeeState {
    pub(super) id: String,
    pub(super) effective_date: Ymd,
    pub(super) amount_cents: i64,
    pub(super) kind: DatedFeeKind,
    pub(super) waived_date: Option<Ymd>,
    pub(super) bill_due_date: Option<Ymd>,
    pub(super) paid_cents: i64,
    pub(super) paid_by: Vec<String>,
}

/// Non-slice credit applied to a bill when a payment paid dated fees (#48/#66) or unbilled added
/// interest (#167) before its scheduled bill(s). Tracked per deposit so forward cash refunds (#163)
/// can cleanly reverse both the bill credit and any displaced scheduled interest.
#[derive(Clone, Debug)]
pub(super) struct BillGapCreditRecord {
    pub(super) deposit_id: String,
    pub(super) bill_no: u32,
    pub(super) is_fee: bool,
    pub(super) ci: i64,
    pub(super) cp: i64,
    pub(super) cf: i64,
}

#[derive(Clone, Copy, Debug, Default)]
pub(super) struct CashRefundOutcome {
    pub(super) rev_prin: i64,
    pub(super) rev_int: i64,
    pub(super) rev_prin_on_top: i64,
    pub(super) rev_gap_pushed_int: i64,
    pub(super) rev_cash_bill_int: i64,
    pub(super) rev_io_reclass_int: i64,
}

pub(super) fn apply_io_reclass(reclass: i64, fee_pushed: &mut i64, io_credit: &mut i64) -> Result<(), String> {
    if reclass > 0 {
        let off_fp = reclass.min(*fee_pushed);
        *fee_pushed -= off_fp;
        *io_credit = checked_add_i64(*io_credit, reclass - off_fp, "amortIoCredit")?;
    } else if reclass < 0 {
        let back = -reclass;
        let off_io = back.min(*io_credit);
        *io_credit -= off_io;
        *fee_pushed = checked_add_i64(*fee_pushed, back - off_io, "amortFeePushedInt")?;
    }
    Ok(())
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct AmortizedPayoffQuote {
    /// Real ledger unpaid principal (`opening + mods - paid - forgiven - setAside`, #80).
    pub real_rem_prin: i64,
    /// Interest already collected on future bills not yet earned by `as_of` (#80).
    pub unearned_interest_paid: i64,
    /// Legacy net effective principal (`(real_rem_prin - unearned_interest_paid).max(0)`).
    pub effective_rem_prin: i64,
    pub total_unpaid_interest: i64,
    pub payoff_total: i64,
    pub prepaid_overpayment: i64,
    /// Unapplied interest credit exceeding owed interest, applied against principal/set-aside at payoff (#150).
    pub excess_int_credit: i64,
    /// Any remaining interest credit exceeding even principal + set-aside + interest (#150).
    pub unabsorbable_int_credit: i64,
    /// Mid-period split anchor date (`YYYY-MM-DD`) for exact `closingSnapshot -> opening` handoff (#158).
    pub closing_split_date: Option<Ymd>,
    /// Pre-split accrued interest through `closing_split_date` (#158).
    pub closing_pre_split_int: Option<i64>,
    /// Principal earning interest from `closing_split_date` forward (#158).
    pub closing_stub_prin: Option<i64>,
    /// Interest earned since the last due date, before money paid ahead and unused interest credits are taken off (#168, #170).
    pub stub_earned: i64,
    /// Principal balance that payoff stub interest accrues on as of `as_of` (#238).
    pub payoff_accrual_principal_cents: i64,
}

/// A balance change and its date.
pub(super) type DatedCents = (Ymd, i64);

/// Splits a period's balance changes into those already inside the bill's opening balance (the bill was rebuilt
/// after them) and those listed next to it in `balanceModCents`.
pub(crate) fn split_period_mods(period_mods: &[DatedCents], balance_mod_cents: i64) -> (&[DatedCents], &[DatedCents]) {
    for at in 0..=period_mods.len() {
        if period_mods[at..].iter().map(|m| m.1).fold(0i64, i64::saturating_add) == balance_mod_cents {
            return period_mods.split_at(at);
        }
    }
    period_mods.split_at(0)
}

/// `AMORTIZED`: the month that a new payment frequency cuts in two. The days before the agreement keep the balance
/// they were counted on; only the days after it count on the new one (#202).
pub(super) struct CutMonth {
    /// The count starts here, with the interest that a hand-over brought along.
    pub(super) from: Ymd,
    pub(super) so_far: i64,
    pub(super) balance: i64,
    /// The balance changes after `from`.
    pub(super) moved: Vec<DatedCents>,
}

impl CutMonth {
    pub(super) fn interest(&self, to: Ymd, accrue: impl Fn(i64, Ymd, Ymd) -> Result<i64, String>) -> Result<i64, String> {
        let (mut from, mut balance, mut sum) = (self.from, self.balance, self.so_far);
        for &(day, amount) in self.moved.iter().chain([&(to, 0)]) {
            let day = day.min(to);
            if day > from {
                if balance > 0 {
                    sum = checked_add_i64(sum, accrue(balance, from, day)?, "cutMonthInterest")?;
                }
                from = day;
            }
            balance = checked_add_i64(balance, amount, "cutMonthBalance")?;
        }
        Ok(sum)
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn eval_opening_prepaid_periods(
    opening_prepaid_periods: &[(Ymd, Ymd, i64, i64)],
    opening_prepaid_io: &[bool],
    as_of: Ymd,
    start: Ymd,
    principal_moves: &[(Ymd, i64)],
    bal_mods: &[(Ymd, i64)],
    amort_refund_moves: &[(Ymd, i64)],
    base_rate_m: i64,
    rate_overrides_m: &[(Ymd, i64)],
    conv: DayCountConvention,
    mode: RoundingMode,
    anchor_day: Option<u8>,
    anchor_schedule: &[(Ymd, u8)],
    periods_per_year: u32,
) -> Result<(i64, i64, Option<i64>), String> {
    if opening_prepaid_periods.is_empty() {
        return Ok((0, 0, None));
    }
    let mut pp_moves: Vec<(Ymd, i64)> = Vec::new();
    pp_moves.extend(principal_moves.iter().copied().filter(|&(d, _)| d >= start && d <= as_of));
    pp_moves.extend(bal_mods.iter().copied().filter(|&(d, _)| d >= start && d <= as_of));
    pp_moves.extend(amort_refund_moves.iter().copied().filter(|&(d, _)| d >= start && d <= as_of));
    pp_moves.sort_by_key(|&(d, _)| d);

    let mut future_prepaid = 0i64;
    let mut extra_unpaid_int = 0i64;
    let mut pp_cum_saved = 0i64;
    let mut pp_active_adj_ob: Option<i64> = None;

    for (k, &(ap_ps, ap_due, ap_ob, ap_paid_int)) in opening_prepaid_periods.iter().enumerate() {
        let is_io_pp = opening_prepaid_io.get(k).copied().unwrap_or(false);
        let has_move_before_due = pp_moves.iter().any(|&(d, _)| d < ap_due);
        if ap_due <= as_of {
            if !is_io_pp && has_move_before_due && ap_paid_int > 0 {
                let prior_delta: i64 = pp_moves
                    .iter()
                    .filter(|&&(d, _)| d <= ap_ps)
                    .map(|&(_, a)| a)
                    .fold(0i64, i64::saturating_add);
                let mut seg_bal = ap_ob.saturating_add(prior_delta).saturating_sub(pp_cum_saved).max(0);
                let mut cur = ap_ps;
                let mut earned = 0i64;
                for &(md, amt) in pp_moves.iter().filter(|&&(d, _)| d > ap_ps && d < ap_due) {
                    if md > cur && seg_bal > 0 {
                        let (part, _) = accrue_across_rates_and_anchors(
                            seg_bal,
                            cur,
                            md,
                            base_rate_m,
                            rate_overrides_m,
                            conv,
                            mode,
                            anchor_day,
                            anchor_schedule,
                            periods_per_year,
                            None,
                            None,
                        )?;
                        earned = checked_add_i64(earned, part, "openingPrepaidEarned")?;
                    }
                    cur = cur.max(md);
                    seg_bal = seg_bal.saturating_add(amt).max(0);
                }
                if ap_due > cur && seg_bal > 0 {
                    let (part, _) = accrue_across_rates_and_anchors(
                        seg_bal,
                        cur,
                        ap_due,
                        base_rate_m,
                        rate_overrides_m,
                        conv,
                        mode,
                        anchor_day,
                        anchor_schedule,
                        periods_per_year,
                        None,
                        None,
                    )?;
                    earned = checked_add_i64(earned, part, "openingPrepaidEarned")?;
                }
                let saved = ap_paid_int.saturating_sub(earned);
                if saved > 0 {
                    future_prepaid = checked_add_i64(future_prepaid, saved, "openingPrepaidSavedInt")?;
                } else if saved < 0 {
                    extra_unpaid_int = checked_add_i64(extra_unpaid_int, -saved, "openingPrepaidExtraInt")?;
                }
                pp_cum_saved = checked_add_i64(pp_cum_saved, saved, "openingPrepaidCumSaved")?;
            }
        } else {
            if ap_paid_int > 0 {
                future_prepaid = checked_add_i64(
                    future_prepaid,
                    ap_paid_int,
                    "openingPrepaidFutureInterestCents",
                )?;
            }
            if !is_io_pp && ap_ps <= as_of && has_move_before_due {
                let prior_delta: i64 = pp_moves
                    .iter()
                    .filter(|&&(d, _)| d <= ap_ps)
                    .map(|&(_, a)| a)
                    .fold(0i64, i64::saturating_add);
                pp_active_adj_ob = Some(
                    ap_ob
                        .saturating_add(prior_delta)
                        .saturating_sub(pp_cum_saved)
                        .max(0),
                );
            }
        }
    }
    Ok((future_prepaid, extra_unpaid_int, pp_active_adj_ob))
}

#[allow(clippy::too_many_arguments)]
pub(super) fn compute_amortized_payoff_as_of(
    waived_months: &[(Ymd, Ymd)],
    as_of: Ymd,
    start: Ymd,
    opening_charged_through: Option<Ymd>,
    opening_stub_opt: Option<(Ymd, i64)>,
    opening_split_opt: Option<(Ymd, i64, Option<i64>)>,
    opening_prepaid_periods: &[(Ymd, Ymd, i64, i64)],
    opening_prepaid_io: &[bool],
    opening_prepaid_io_orig_open: &[i64],
    opening_principal: i64,
    opening_unpaid_interest: i64,
    fee_pushed_interest: i64,
    io_overpaid_credit: i64,
    bal_mods: &[(Ymd, i64)],
    total_paid_principal: i64,
    forgiven_principal: i64,
    int_credit_to_prin: i64,
    set_aside_cents: i64,
    capitalized_principal: i64,
    set_aside_from_principal: i64,
    unapplied_interest_credit: i64,
    principal_moves: &[(Ymd, i64)],
    amort_refund_moves: &[(Ymd, i64)],
    bills: &[ServicingBill],
    bill_dates: &[(Ymd, Ymd)],
    deferred_carried_after: &[i64],
    next_bill_carried_after: &[i64],
    at_end_carried_after: &[i64],
    opening_deferred_int: i64,
    opening_next_bill_int: i64,
    opening_at_end_int: i64,
    dated_fees: &[DatedFeeState],
    base_rate_m: i64,
    rate_overrides_m: &[(Ymd, i64)],
    conv: DayCountConvention,
    mode: RoundingMode,
    anchor_day: Option<u8>,
    anchor_schedule: &[(Ymd, u8)],
    periods_per_year: u32,
    is_io_bill: &[bool],
    amort_prin_timeline: &[(Ymd, i64)],
    mut trace: Option<&mut Vec<AccrualStretchLine>>,
) -> Result<AmortizedPayoffQuote, String> {
    let mut mod_as_of = 0i64;
    for &(md, amt) in bal_mods {
        if md <= as_of {
            mod_as_of = checked_add_i64(mod_as_of, amt, "modCentsAsOf")?;
        }
    }
    let gross_prin = checked_add_i64(
        checked_add_i64(opening_principal, mod_as_of, "remainingPrincipalCents")?,
        capitalized_principal,
        "remainingPrincipalCents",
    )?;
    let rem_prin = checked_sub_i64(
        checked_sub_i64(
            checked_sub_i64(
                checked_sub_i64(gross_prin, total_paid_principal, "remainingPrincipalCents")?,
                forgiven_principal,
                "remainingPrincipalCents",
            )?,
            int_credit_to_prin,
            "remainingPrincipalCents",
        )?,
        set_aside_from_principal,
        "remainingPrincipalCents",
    )?
    .max(0);

    let mut unpaid_fees = 0i64;
    let mut unpaid_billed_interest =
        checked_add_i64(opening_unpaid_interest, fee_pushed_interest, "unpaidBilledInterestCents")?;
    let mut last_billed_idx: Option<usize> = None;
    let mut remaining_future_prepaid = io_overpaid_credit.max(0);
    let mut future_prepaid_principal = 0i64;

    for (idx, (b, &(_, due_ymd))) in bills.iter().zip(bill_dates.iter()).enumerate() {
        if due_ymd <= as_of {
            unpaid_fees = checked_add_i64(
                unpaid_fees,
                (b.scheduled_fees_cents - b.paid_fees_cents).max(0),
                "unpaidFeesCents",
            )?;
            let rem_int = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
            unpaid_billed_interest =
                checked_add_i64(unpaid_billed_interest, rem_int, "unpaidBilledInterestCents")?;
            last_billed_idx = Some(idx);
        } else {
            remaining_future_prepaid = checked_add_i64(
                remaining_future_prepaid,
                b.paid_interest_cents,
                "futurePrepaidInterestCents",
            )?;
            if b.paid_interest_cents > 0 {
                future_prepaid_principal = checked_add_i64(
                    future_prepaid_principal,
                    b.paid_principal_cents,
                    "futurePrepaidPrincipalCents",
                )?;
            }
        }
    }
    for df in dated_fees {
        if df.effective_date <= as_of && df.waived_date.is_none_or(|wd| as_of < wd) {
            unpaid_fees = checked_add_i64(
                unpaid_fees,
                (df.amount_cents - df.paid_cents).max(0),
                "unpaidFeesCents",
            )?;
        }
    }

    let (pp_future_prepaid, pp_extra_unpaid_int, pp_active_adj_ob) =
        eval_opening_prepaid_periods(
            opening_prepaid_periods,
            opening_prepaid_io,
            as_of,
            start,
            principal_moves,
            bal_mods,
            amort_refund_moves,
            base_rate_m,
            rate_overrides_m,
            conv,
            mode,
            anchor_day,
            anchor_schedule,
            periods_per_year,
        )?;
    remaining_future_prepaid = checked_add_i64(
        remaining_future_prepaid,
        pp_future_prepaid,
        "openingPrepaidFutureInterestCents",
    )?;
    unpaid_billed_interest = checked_add_i64(
        unpaid_billed_interest,
        pp_extra_unpaid_int,
        "openingPrepaidExtraInt",
    )?;

    // Include all three waiting-skip-interest buckets (`NEXT_PAYMENTS`, `NEXT_BILL`, `AT_END`, #117).
    let mut deferred_unpaid = match last_billed_idx {
        Some(li) => checked_add_i64(
            checked_add_i64(
                deferred_carried_after[li],
                next_bill_carried_after.get(li).copied().unwrap_or(0),
                "waitingInterestCents",
            )?,
            at_end_carried_after.get(li).copied().unwrap_or(0),
            "waitingInterestCents",
        )?,
        None => checked_add_i64(
            checked_add_i64(opening_deferred_int, opening_next_bill_int, "waitingInterestCents")?,
            opening_at_end_int,
            "waitingInterestCents",
        )?,
    };
    if deferred_unpaid > 0 && remaining_future_prepaid > 0 {
        let offset = deferred_unpaid.min(remaining_future_prepaid);
        deferred_unpaid -= offset;
        remaining_future_prepaid -= offset;
    }
    unpaid_billed_interest =
        checked_add_i64(unpaid_billed_interest, deferred_unpaid, "unpaidBilledInterestCents")?;

    let accrual_anchor = match (last_billed_idx.map(|i| bill_dates[i].1), opening_charged_through) {
        // After a hand-off an older bill may still be open while a later one is paid. Interest is charged
        // through `interestChargedThrough` already, so don't charge the time since that older bill again (#158).
        (Some(due), Some(through)) if through <= as_of => due.max(through),
        (Some(due), _) => due,
        (None, through) => through.unwrap_or(start),
    };
    // Issue #76, #80, #115: Accrue stub interest on the next scheduled bill's opening balance so the
    // daily payoff quote converges continuously to the scheduled bill (falling back to real principal
    // + prepaid principal past maturity or when the next bill has zero opening balance).
    let next_bill_idx = last_billed_idx.map_or(0, |i| i + 1);
    let active_prepaid_period_idx = if next_bill_idx == 0 {
        let base_anchor = match (last_billed_idx.map(|i| bill_dates[i].1), opening_charged_through) {
            (Some(due), Some(through)) if through <= as_of => due.max(through),
            (Some(due), _) => due,
            (None, through) => through.unwrap_or(start),
        };
        let nb_anchor = bills
            .get(next_bill_idx)
            .and_then(|nb| Ymd::parse(&nb.period_start))
            .filter(|&ps| ps > base_anchor && ps <= as_of)
            .unwrap_or(base_anchor);
        if as_of < nb_anchor {
            opening_prepaid_periods
                .iter()
                .position(|&(ap_ps, ap_due, _, _)| ap_ps <= as_of && as_of < ap_due)
        } else {
            None
        }
    } else {
        None
    };
    let active_prepaid_period = active_prepaid_period_idx.map(|k| opening_prepaid_periods[k]);
    let active_prepaid_period_is_io = active_prepaid_period_idx
        .is_some_and(|k| opening_prepaid_io.get(k).copied().unwrap_or(false));
    let active_prepaid_io_bal_offset = active_prepaid_period_idx
        .filter(|&k| opening_prepaid_io.get(k).copied().unwrap_or(false))
        .map(|k| {
            opening_prepaid_io_orig_open
                .get(k)
                .copied()
                .unwrap_or(opening_prepaid_periods[k].2)
                .saturating_sub(opening_principal)
        })
        .unwrap_or(0);
    let accrual_anchor = if let Some((ap_ps, _, _, _)) = active_prepaid_period {
        ap_ps
    } else if let Some(nb) = bills.get(next_bill_idx) {
        if let Some(ps) = Ymd::parse(&nb.period_start) {
            if ps > accrual_anchor && ps <= as_of {
                ps
            } else {
                accrual_anchor
            }
        } else {
            accrual_anchor
        }
    } else {
        accrual_anchor
    };
    let mut mods_inside: Vec<(Ymd, i64)> = Vec::new();
    let mut mods_beside: Vec<(Ymd, i64)> = Vec::new();
    let stub_basis_prin = if let Some((ap_ps, _ap_due, ap_ob, _)) = active_prepaid_period {
        if rem_prin > 0 {
            mods_inside.extend(bal_mods.iter().copied().filter(|&(d, _)| d > ap_ps && d <= as_of));
            mods_inside.extend(
                amort_refund_moves
                    .iter()
                    .copied()
                    .filter(|&(d, _)| d > ap_ps && d <= as_of),
            );
            pp_active_adj_ob.unwrap_or(ap_ob)
        } else {
            0
        }
    } else {
        match bills.get(next_bill_idx) {
            Some(b) if (rem_prin > 0 || set_aside_cents > 0) && b.opening_balance_cents > 0 => {
                let next_due = bill_dates[next_bill_idx].1;
                let is_last_next = next_bill_idx + 1 == bills.len();
                let in_period: Vec<(Ymd, i64)> = bal_mods
                    .iter()
                    .copied()
                    .filter(|&(d, _)| d >= accrual_anchor && (d < next_due || (is_last_next && d == next_due)))
                    .collect();
                let (inside, beside) = split_period_mods(&in_period, b.balance_mod_cents);
                mods_inside.extend(inside.iter().copied().filter(|&(d, _)| d <= as_of));
                mods_beside.extend(beside.iter().copied().filter(|&(d, _)| d <= as_of));
                mods_beside.extend(
                    amort_refund_moves
                        .iter()
                        .copied()
                        .filter(|&(d, _)| d > accrual_anchor && d <= as_of),
                );
                b.opening_balance_cents
            }
            _ => {
                // No bill left to take the balance from: today's principal has every change so far in it.
                // However, if a future bill exists with `opening_balance_cents == 0` because unpaid past-due
                // bills already cover all remaining principal (e.g. credit spill zeroed the tail bill), do
                // not accrue phantom stub interest on already-billed past-due principal.
                let due_unpaid_prin: i64 = bills[..next_bill_idx]
                    .iter()
                    .map(|db| (db.scheduled_principal_cents - db.paid_principal_cents).max(0))
                    .sum();
                // #298.4 / #298.8: Late-fee gap credits displace principal on due bills without removing
                // that principal from the bills; count the principal portion (net of pushed interest).
                let due_fee_credit_prin: i64 = bills[..next_bill_idx]
                    .iter()
                    .map(|db| db.late_fee_credit_cents.max(0))
                    .fold(0i64, i64::saturating_add)
                    .saturating_sub(fee_pushed_interest.max(0));
                let bills_ended = bills.get(next_bill_idx).is_some_and(|b| b.opening_balance_cents == 0)
                    && due_unpaid_prin.saturating_add(due_fee_credit_prin) > 0;
                if rem_prin > 0 && bills_ended {
                    // The due bills hold the principal of the schedule. Only what was added since the last due date bears
                    // interest until the next one, from its own day, as the next bill will charge it.
                    let since: Vec<(Ymd, i64)> = bal_mods
                        .iter()
                        .chain(amort_refund_moves)
                        .copied()
                        .filter(|&(d, _)| d >= accrual_anchor && d <= as_of)
                        .collect();
                    mods_inside.extend(since.iter().copied().filter(|&(d, _)| d > accrual_anchor));
                    let moves = principal_moves.iter().filter(|&&(d, _)| d > accrual_anchor && d <= as_of);
                    let moved_since: i64 = moves.clone().map(|m| m.1).fold(0i64, i64::saturating_add);
                    // A later bill that was emptied since then held its part until that day.
                    let taken: i64 = moves
                        .chain(&since)
                        .map(|m| m.1.min(0))
                        .fold(0i64, i64::saturating_add)
                        .saturating_neg();
                    let held_before = last_billed_idx.map_or(0, |i| bills[i].closing_balance_cents.clamp(0, taken));
                    since
                        .iter()
                        .map(|m| m.1)
                        .fold(moved_since.saturating_add(held_before), i64::saturating_add)
                } else if rem_prin > 0 {
                    mods_inside.extend(bal_mods.iter().copied().filter(|&(d, _)| d > accrual_anchor && d <= as_of));
                    mods_inside.extend(
                        amort_refund_moves
                            .iter()
                            .copied()
                            .filter(|&(d, _)| d > accrual_anchor && d <= as_of),
                    );
                    // #311: What interest-only bills gave back when they went down is principal paid, too.
                    checked_add_i64(
                        (rem_prin - io_overpaid_credit.max(0)).max(0),
                        future_prepaid_principal,
                        "amortStubBasisPrin",
                    )?
                } else {
                    0
                }
            }
        }
    };
    // Issue #114: Principal moved inside `(accrual_anchor, as_of]` (`SET_ASIDE`, `ADD_TO_PRINCIPAL`)
    // counts strictly from its own effective date. So does an advance or a reduction.
    let mut moved: Vec<(Ymd, i64)> = principal_moves
        .iter()
        .copied()
        .filter(|&(d, _)| d > accrual_anchor && d <= as_of)
        .collect();
    moved.extend(mods_inside);
    let moved_sum: i64 = moved.iter().map(|m| m.1).fold(0i64, i64::saturating_add);
    let stub_basis_prin = match active_prepaid_period {
        // The balance a prepaid month opened with doesn't have what moved inside the month.
        Some(_) if rem_prin > 0 => checked_add_i64(stub_basis_prin, moved_sum, "amortStubBasisPrin")?,
        _ => stub_basis_prin,
    };
    moved.extend(mods_beside);
    moved.sort_by_key(|&(d, _)| d);
    let mut closing_split_date: Option<Ymd> = None;
    let mut closing_pre_split_int: Option<i64> = None;
    let mut closing_stub_prin: Option<i64> = None;
    let mut stub_earned = 0i64;
    // #192: A month skipped with `WAIVED` costs nothing from its first day on;
    // skip both fully waived ranges and any waived sub-interval overlapping a partial range.
    let fully_waived = waived_months
        .iter()
        .any(|&(a, b)| accrual_anchor >= a && as_of <= b);
    let mut payoff_accrual_principal_cents = if (rem_prin <= 0 && set_aside_cents <= 0) || fully_waived {
        0
    } else {
        stub_basis_prin.max(0)
    };
    let accrue_unwaived = |principal: i64,
                           seg_from: Ymd,
                           seg_to: Ymd,
                           trace_opt: Option<&mut Vec<AccrualStretchLine>>,
                           note_opt: Option<&str>|
     -> Result<i64, String> {
        if principal <= 0 || seg_to <= seg_from {
            return Ok(0);
        }
        if !waived_months.iter().any(|&(a, b)| a < seg_to && b > seg_from) {
            return accrue_across_rates_and_anchors(
                principal,
                seg_from,
                seg_to,
                base_rate_m,
                rate_overrides_m,
                conv,
                mode,
                anchor_day,
                anchor_schedule,
                periods_per_year,
                trace_opt,
                note_opt,
            )
            .map(|(v, _)| v);
        }
        let mut ivs: Vec<(Ymd, Ymd)> = waived_months.to_vec();
        ivs.sort();
        let mut total = 0i64;
        let mut cur = seg_from;
        let mut t_mut = trace_opt;
        for (a, b) in ivs {
            if b <= cur {
                continue;
            }
            if a >= seg_to {
                break;
            }
            if a > cur {
                let (part, _) = accrue_across_rates_and_anchors(
                    principal,
                    cur,
                    a,
                    base_rate_m,
                    rate_overrides_m,
                    conv,
                    mode,
                    anchor_day,
                    anchor_schedule,
                    periods_per_year,
                    t_mut.as_deref_mut(),
                    note_opt,
                )?;
                total = checked_add_i64(total, part, "amortStubCents")?;
            }
            cur = cur.max(b);
        }
        if seg_to > cur {
            let (part, _) = accrue_across_rates_and_anchors(
                principal,
                cur,
                seg_to,
                base_rate_m,
                rate_overrides_m,
                conv,
                mode,
                anchor_day,
                anchor_schedule,
                periods_per_year,
                t_mut,
                note_opt,
            )?;
            total = checked_add_i64(total, part, "amortStubCents")?;
        }
        Ok(total)
    };
    let (stub_gross, excess_future_prepaid) = if !fully_waived
        && as_of >= accrual_anchor
        && (stub_basis_prin > 0 || !moved.is_empty())
    {
        let hd_ok = opening_stub_opt.map(|(hd, _)| hd);
        let use_opening_split = opening_split_opt.and_then(|(sd, pre_int, sp_opt)| {
            let hd = hd_ok.unwrap_or(sd);
            if last_billed_idx.is_none_or(|i| bill_dates[i].1 <= hd)
                && sd >= accrual_anchor
                && sd <= hd
                && as_of >= hd
            {
                Some((sd, pre_int, sp_opt))
            } else {
                None
            }
        });
        // #145 Small #8 & #158: When handed off mid-period (no bill has come due since handoff),
        // preserve exact split state (`currentPeriodSplitDate`, `currentPeriodPreSplitInterestCents`,
        // `currentPeriodStubPrincipalCents`) if present, else fall back to legacy `accruedSinceDueDateCents`.
        let is_io_next = is_io_bill.get(next_bill_idx).copied().unwrap_or(false);
        let use_opening_stub = if use_opening_split.is_none() {
            opening_stub_opt
                .filter(|&(hd, _)| last_billed_idx.is_none_or(|i| bill_dates[i].1 <= hd))
                .filter(|&(hd, pre)| pre > 0 && hd > accrual_anchor && as_of >= hd)
                .filter(|&(hd, pre)| {
                    if is_io_next {
                        return true;
                    }
                    let flat_prin = (stub_basis_prin - moved_sum).max(0);
                    let flat_to_hd = accrue_across_rates_and_anchors(
                        flat_prin,
                        accrual_anchor,
                        hd,
                        base_rate_m,
                        rate_overrides_m,
                        conv,
                        mode,
                        anchor_day,
                        anchor_schedule,
                        periods_per_year,
                        None,
                        None,
                    )
                    .ok()
                    .map(|(v, _)| v);
                    flat_to_hd != Some(pre)
                })
        } else {
            None
        };
        let (mut held, mut seg_from, mut sg, iter_moved): (i64, Ymd, i64, Vec<(Ymd, i64)>) =
            if let Some((sd, pre_int, sp_opt)) = use_opening_split {
                let post_moved: Vec<(Ymd, i64)> = moved.into_iter().filter(|&(d, _)| d >= sd).collect();
                let held = sp_opt.unwrap_or_else(|| {
                    if is_io_next && last_billed_idx.is_none() {
                        rem_prin
                    } else {
                        (stub_basis_prin - moved_sum).max(0)
                    }
                });
                (held, sd, pre_int, post_moved)
            } else if let Some((hd, pre_stub)) = use_opening_stub {
                let (before, post_moved): (Vec<_>, Vec<(Ymd, i64)>) =
                    moved.into_iter().partition(|&(d, _)| d <= hd);
                let held = if is_io_next && last_billed_idx.is_none() {
                    rem_prin
                } else {
                    (stub_basis_prin - moved_sum + before.iter().map(|m| m.1).sum::<i64>()).max(0)
                };
                (held, hd, pre_stub, post_moved)
            } else {
                ((stub_basis_prin - moved_sum).max(0), accrual_anchor, 0i64, moved)
            };
        let mut had_mid_split = use_opening_split.is_some()
            || use_opening_stub.is_some()
            || held != stub_basis_prin
            || !iter_moved.is_empty();
        let mut tail_start_d = seg_from;
        let mut pre_tail_sg = sg;
        let mut tail_held = held;
        if use_opening_split.is_none()
            && use_opening_stub.is_none()
            && (is_io_bill.get(next_bill_idx).copied().unwrap_or(false)
                || active_prepaid_period_is_io)
            && !amort_prin_timeline.is_empty()
            && rem_prin > 0
            && as_of > accrual_anchor
        {
            // #145 Small #8 & #381 Point 4: Match `refresh_io_bills` on IO loans (including prepaid
            // IO periods carried across hand-over) by walking `amort_prin_timeline` across `[accrual_anchor, as_of]`.
            let io_bal_off = if active_prepaid_period_is_io {
                active_prepaid_io_bal_offset
            } else {
                0
            };
            let mut io_held = amort_prin_timeline
                .iter()
                .rev()
                .find(|&&(d, _)| d <= accrual_anchor)
                .map(|&(_, p)| p.saturating_add(io_bal_off).max(0))
                .unwrap_or(stub_basis_prin);
            let mut io_from = accrual_anchor;
            sg = 0;
            had_mid_split = io_held != stub_basis_prin;
            tail_start_d = io_from;
            pre_tail_sg = 0;
            tail_held = io_held;
            for &(pd, np) in amort_prin_timeline {
                let adj_np = np.saturating_add(io_bal_off).max(0);
                if pd > io_from && pd < as_of {
                    if io_held > 0 {
                        let part = accrue_unwaived(
                            io_held,
                            io_from,
                            pd,
                            trace.as_deref_mut(),
                            Some("Amortized stub accrual"),
                        )?;
                        sg = checked_add_i64(sg, part, "amortStubCents")?;
                    }
                    had_mid_split = true;
                    io_from = pd;
                    io_held = adj_np;
                    tail_start_d = io_from;
                    pre_tail_sg = sg;
                    tail_held = io_held;
                } else if pd == io_from {
                    io_held = adj_np;
                    tail_held = io_held;
                    if io_held != stub_basis_prin {
                        had_mid_split = true;
                    }
                }
            }
            if as_of > io_from && io_held > 0 {
                tail_start_d = io_from;
                pre_tail_sg = sg;
                tail_held = io_held;
                let part = accrue_unwaived(
                    io_held,
                    io_from,
                    as_of,
                    trace.as_deref_mut(),
                    Some("Amortized stub accrual"),
                )?;
                sg = checked_add_i64(sg, part, "amortStubCents")?;
            }
        } else {
            for (to, change) in iter_moved.into_iter().chain(std::iter::once((as_of, 0))) {
                if to > seg_from {
                    tail_start_d = seg_from;
                    pre_tail_sg = sg;
                    tail_held = held;
                    if held > 0 {
                        let part = accrue_unwaived(
                            held,
                            seg_from,
                            to,
                            trace.as_deref_mut(),
                            Some("Amortized stub accrual"),
                        )?;
                        sg = checked_add_i64(sg, part, "amortStubCents")?;
                    }
                }
                seg_from = to;
                held = checked_add_i64(held, change, "amortStubSegPrin")?.max(0);
                if change != 0 {
                    tail_start_d = seg_from;
                    pre_tail_sg = sg;
                    tail_held = held;
                }
            }
        }
    if as_of > accrual_anchor {
        let has_rate_in_tail = rate_overrides_m
            .iter()
            .any(|&(rd, _)| rd > tail_start_d && rd <= as_of);
        let has_anchor_in_tail = anchor_schedule
            .iter()
            .any(|&(ad, _)| ad > tail_start_d && ad <= as_of);
        let has_anchor_change_in_tail = matches!(
            conv,
            DayCountConvention::Thirty360
                | DayCountConvention::Thirty360Us
                | DayCountConvention::ActualActualIcma
        ) && {
            let start_anc = anchor_schedule
                .iter()
                .rev()
                .find(|(ad, _)| *ad <= tail_start_d)
                .map(|(_, a)| *a)
                .or(anchor_day);
            anchor_schedule
                .iter()
                .any(|&(ad, a)| ad > tail_start_d && ad <= as_of && Some(a) != start_anc)
        };
        if has_rate_in_tail || has_anchor_change_in_tail || (had_mid_split && has_anchor_in_tail) {
            closing_split_date = Some(as_of);
            closing_pre_split_int = Some(sg);
            closing_stub_prin = Some(tail_held);
        } else if had_mid_split {
            closing_split_date = Some(tail_start_d);
            closing_pre_split_int = Some(pre_tail_sg);
            closing_stub_prin = Some(tail_held);
        }
    }
        stub_earned = sg.max(0);
        payoff_accrual_principal_cents = tail_held.max(0);
        let offset = sg.min(remaining_future_prepaid);
        (sg - offset, remaining_future_prepaid - offset)
    } else {
        (0, remaining_future_prepaid)
    };

    let raw_total_unpaid_interest =
        checked_add_i64(unpaid_billed_interest, stub_gross, "accruedInterestToSnapshotCents")?;
    let net_unpaid_interest_signed =
        checked_sub_i64(raw_total_unpaid_interest, unapplied_interest_credit, "accruedInterestToSnapshotCents")?;
    let total_unpaid_interest = net_unpaid_interest_signed.max(0);
    let raw_excess_int_credit = (-net_unpaid_interest_signed).max(0);
    let gross_owed = checked_add_i64(
        checked_add_i64(
            checked_add_i64(rem_prin, set_aside_cents, "payoffQuoteCents")?,
            total_unpaid_interest,
            "payoffQuoteCents",
        )?,
        unpaid_fees,
        "payoffQuoteCents",
    )?;
    let payoff_before_int_credit = checked_sub_i64(gross_owed, excess_future_prepaid, "payoffQuoteCents")?;
    let excess_int_credit =
        raw_excess_int_credit.min((payoff_before_int_credit - unpaid_fees).max(0));
    let unabsorbable_int_credit = raw_excess_int_credit - excess_int_credit;
    let payoff_signed = checked_sub_i64(payoff_before_int_credit, excess_int_credit, "payoffQuoteCents")?;
    let payoff_total = payoff_signed.max(0);
    let prepaid_overpayment = (-payoff_before_int_credit).max(0);
    let effective_rem_prin = (rem_prin - excess_future_prepaid).max(0);

    Ok(AmortizedPayoffQuote {
        real_rem_prin: rem_prin,
        unearned_interest_paid: excess_future_prepaid,
        effective_rem_prin,
        total_unpaid_interest,
        payoff_total,
        prepaid_overpayment,
        excess_int_credit,
        unabsorbable_int_credit,
        closing_split_date,
        closing_pre_split_int,
        closing_stub_prin,
        stub_earned,
        payoff_accrual_principal_cents,
    })
}

/// Rebalance cash counted on interest-only bills (#119, #164):
/// - Phase 1 (shrink): moves excess cash (`paid_principal` first, then `paid_interest`) above an IO
///   bill's current obligation forward onto subsequent bills.
/// - Phase 2 (grow): when `allow_pull_back` is true (FIFO/CustomOrder) and an IO bill grew after a
///   refund while later bills hold paid cash, pulls cash back from the latest later bill(s) to cover it.
///
/// Returns the signed net interest cents reclassified out of IO bills (positive when interest moved
/// onto later principal/unapplied, negative when later principal moved back onto IO interest).
pub(super) fn rebalance_io_bills(
    b_list: &mut [ServicingBill],
    io_flags: &[bool],
    from: usize,
    allow_pull_back: bool,
    fees_in_total_due: bool,
    fees_last_outside: bool,
    non_slice_credits: &[i64],
) -> i64 {
    let int_before: i64 = b_list
        .get(from..)
        .map(|s| s.iter().map(|b| b.paid_interest_cents).fold(0i64, i64::saturating_add))
        .unwrap_or(0);
    // Phase 1: shrink — push excess cash forward from overpaid IO bills.
    for i in from..b_list.len() {
        if !io_flags.get(i).copied().unwrap_or(false) {
            continue;
        }
        let max_ip = b_list[i]
            .paid_principal_cents
            .max(0)
            .saturating_add(b_list[i].paid_interest_cents.max(0));
        let mut extra = if fees_last_outside && !fees_in_total_due {
            max_ip.saturating_sub(b_list[i].scheduled_interest_cents.max(0)).max(0)
        } else {
            let on_top = if fees_in_total_due {
                0
            } else {
                fee_on_top(&b_list[i], non_slice_credits.get(i).copied().unwrap_or(0))
            };
            b_list[i]
                .total_paid_cents
                .saturating_sub(b_list[i].total_due_cents)
                .saturating_sub(on_top)
                .max(0)
                .min(max_ip)
        };
        if extra <= 0 {
            continue;
        }
        let from_p = extra.min(b_list[i].paid_principal_cents.max(0));
        let from_i = (extra - from_p).min(b_list[i].paid_interest_cents.max(0));
        let moved = from_p + from_i;
        if moved <= 0 {
            continue;
        }
        b_list[i].paid_principal_cents -= from_p;
        b_list[i].paid_interest_cents -= from_i;
        b_list[i].total_paid_cents -= moved;
        b_list[i].remaining_due_cents = (b_list[i].total_due_cents - b_list[i].total_paid_cents).max(0);
        extra = moved;
        for b in b_list.iter_mut().skip(i + 1) {
            if extra <= 0 {
                break;
            }
            let take = extra.min(b.remaining_due_cents);
            let to_int = take.min((b.scheduled_interest_cents - b.paid_interest_cents).max(0));
            let to_prin = (take - to_int).min((b.scheduled_principal_cents - b.paid_principal_cents).max(0));
            let to_fees = take - to_int - to_prin;
            b.paid_interest_cents += to_int;
            b.paid_principal_cents += to_prin;
            b.paid_fees_cents += to_fees;
            b.total_paid_cents += take;
            b.remaining_due_cents -= take;
            extra -= take;
        }
    }
    // Phase 2: grow — pull cash back from later bills to cover an IO bill that increased after refund.
    if allow_pull_back {
        for i in from..b_list.len() {
            if !io_flags.get(i).copied().unwrap_or(false)
                || b_list[i].total_due_cents <= 0
                || b_list[i].remaining_due_cents <= 0
            {
                continue;
            }
            let mut need = b_list[i].remaining_due_cents;
            for j in ((i + 1)..b_list.len()).rev() {
                if need <= 0 {
                    break;
                }
                let ip_paid = b_list[j]
                    .paid_principal_cents
                    .max(0)
                    .saturating_add(b_list[j].paid_interest_cents.max(0));
                let nsc = non_slice_credits.get(j).copied().unwrap_or(0).max(0);
                let avail = ip_paid.saturating_sub(nsc).max(0);
                let take = need.min(avail);
                if take <= 0 {
                    continue;
                }
                let cut_p = take.min(b_list[j].paid_principal_cents.max(0));
                let cut_i = take - cut_p;
                b_list[j].paid_principal_cents -= cut_p;
                b_list[j].paid_interest_cents -= cut_i;
                b_list[j].total_paid_cents -= take;
                b_list[j].remaining_due_cents = (b_list[j].total_due_cents - b_list[j].total_paid_cents).max(0);

                let add_i = take.min((b_list[i].scheduled_interest_cents - b_list[i].paid_interest_cents).max(0));
                let add_f = if fees_in_total_due {
                    (take - add_i).min((b_list[i].scheduled_fees_cents - b_list[i].paid_fees_cents).max(0))
                } else {
                    0
                };
                let add_p = take - add_i - add_f;
                b_list[i].paid_interest_cents += add_i;
                b_list[i].paid_fees_cents += add_f;
                b_list[i].paid_principal_cents += add_p;
                b_list[i].total_paid_cents += take;
                b_list[i].remaining_due_cents = (b_list[i].total_due_cents - b_list[i].total_paid_cents).max(0);

                need -= take;
            }
        }
    }
    let int_after: i64 = b_list
        .get(from..)
        .map(|s| s.iter().map(|b| b.paid_interest_cents).fold(0i64, i64::saturating_add))
        .unwrap_or(0);
    int_before.saturating_sub(int_after)
}

/// Exact single-period interest calculation for `MONTHLY_ON_BALANCE` using checked `i128` arithmetic.
pub(super) fn round_whole_period_interest(
    principal_cents: i64,
    rate_m: i64,
    ppy: u32,
    rounding_mode: RoundingMode,
    ctx: &str,
) -> Result<i64, String> {
    let num = (principal_cents as i128)
        .checked_mul(rate_m as i128)
        .ok_or_else(|| format!("{ctx} overflow"))?;
    let den = (ppy as i128) * 1_000_000i128;
    i128_to_i64_checked(round_rational(num, den, rounding_mode), ctx)
}

/// Sort dated balance deltas, combine same-day entries with checked addition, and drop zeroes.
pub(super) fn net_dated_deltas(mut raw: Vec<(Ymd, i64)>, ctx: &str) -> Result<Vec<(Ymd, i64)>, String> {
    raw.sort_by_key(|&(d, _)| d);
    let mut net: Vec<(Ymd, i64)> = Vec::with_capacity(raw.len());
    for (d, a) in raw {
        if let Some(last) = net.last_mut().filter(|(ld, _)| *ld == d) {
            last.1 = checked_add_i64(last.1, a, ctx)?;
        } else {
            net.push((d, a));
        }
    }
    net.retain(|&(_, a)| a != 0);
    Ok(net)
}

/// Collect sorted, deduplicated lifecycle event dates up to `snapshot` (for DSI/MOB/AMORT day loops).
pub(super) fn collect_lifecycle_dates(
    snapshot: Ymd,
    forgive_dates: impl IntoIterator<Item = Ymd>,
    int_adjs: &[(Ymd, usize, &ServicingInterestAdjustment)],
    has_forgive: bool,
    include_positive_int_adjs: bool,
    dated_fees: &[DatedFeeState],
    extra_dates: impl IntoIterator<Item = Ymd>,
) -> Vec<Ymd> {
    let mut dates: Vec<Ymd> = forgive_dates.into_iter().collect();
    let has_neg_or_forgive =
        int_adjs.iter().any(|(_, _, a)| a.amount_cents < 0) || has_forgive;
    for &(d, _, adj) in int_adjs {
        if d <= snapshot && (include_positive_int_adjs || adj.amount_cents < 0) {
            dates.push(d);
        }
    }
    if has_neg_or_forgive {
        for df in dated_fees {
            if let Some(wd) = df.waived_date {
                if wd <= snapshot {
                    dates.push(wd);
                }
            }
        }
    }
    dates.extend(extra_dates);
    dates.sort();
    dates.dedup();
    dates
}

/// Reduce active unwaived dated fees effective on or before `cutoff` by up to `max_cents`.
pub(super) fn consume_dated_fees_up_to(
    df_list: &mut [DatedFeeState],
    cutoff: Ymd,
    max_cents: i64,
) -> i64 {
    let mut rem = max_cents;
    let mut taken = 0i64;
    for df in df_list.iter_mut() {
        if rem <= 0 {
            break;
        }
        if df.effective_date <= cutoff && df.waived_date.is_none_or(|w| cutoff < w) {
            let u = (df.amount_cents - df.paid_cents).max(0);
            let take = rem.min(u);
            if take > 0 {
                df.amount_cents -= take;
                rem -= take;
                taken += take;
            }
        }
    }
    taken
}

/// Waive all active unwaived dated fees effective on or before `cutoff` and all unpaid bill fees.
/// Returns what was owed of them on that day: the fee of a bill that is not due yet is dropped, but nobody owed it.
pub(super) fn waive_all_open_fees(
    df_list: &mut [DatedFeeState],
    b_list: &mut [ServicingBill],
    bd_list: &[(Ymd, Ymd)],
    cutoff: Ymd,
) -> Result<i64, String> {
    let mut rem_fees = 0i64;
    for df in df_list.iter_mut() {
        if df.effective_date <= cutoff && df.waived_date.is_none_or(|w| cutoff < w) {
            let u = (df.amount_cents - df.paid_cents).max(0);
            rem_fees = checked_add_i64(rem_fees, u, "forgivenFeesCents")?;
            df.waived_date = Some(cutoff);
        }
    }
    for (i, b) in b_list.iter_mut().enumerate() {
        if bd_list.get(i).is_none_or(|&(_, due)| due <= cutoff) {
            let u = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
            rem_fees = checked_add_i64(rem_fees, u, "forgivenFeesCents")?;
        }
        b.scheduled_fees_cents = b.paid_fees_cents;
    }
    Ok(rem_fees)
}

/// Lower past-due bills' remaining scheduled interest FIFO through `cutoff`.
/// Returns total cents taken off bills.
pub(super) fn reduce_past_due_bill_interest_fifo(
    b_list: &mut [ServicingBill],
    bd_list: &[(Ymd, Ymd)],
    cutoff: Ymd,
    max_cents: i64,
    clamp_to_remaining: bool,
    io_range: Option<(usize, usize)>,
    io_taken_off: &mut HashMap<u32, i64>,
) -> i64 {
    let mut rem = max_cents;
    let mut taken = 0i64;
    for (i, (b, &(_, due_y))) in b_list.iter_mut().zip(bd_list.iter()).enumerate() {
        if rem <= 0 || due_y > cutoff {
            break;
        }
        let bi_rem = (b.scheduled_interest_cents - b.paid_interest_cents).max(0);
        let avail = if clamp_to_remaining {
            bi_rem.min(b.remaining_due_cents)
        } else {
            bi_rem
        };
        let take = rem.min(avail);
        if take > 0 {
            b.scheduled_interest_cents -= take;
            b.total_due_cents = (b.total_due_cents - take).max(0);
            b.remaining_due_cents = (b.remaining_due_cents - take).max(0);
            if b.remaining_due_cents == 0 {
                b.days_past_due = 0;
                b.status = "PAID".into();
            }
            if io_range.is_none_or(|(start, end)| i >= start && i < end) {
                *io_taken_off.entry(b.bill_no).or_insert(0) += take;
            }
            rem -= take;
            taken += take;
        }
    }
    taken
}

pub(super) fn emit_credit_exceeds_balance_warning(
    warnings: &mut Vec<ServicingWarning>,
    id: Option<String>,
    date: Ymd,
    raw_cr: i64,
    prin_and_sa: i64,
    applied_cr: i64,
) {
    if raw_cr > applied_cr {
        warnings.push(ServicingWarning {
            code: "INTEREST_CREDIT_EXCEEDS_BALANCE".into(),
            id,
            date: Some(date.to_iso()),
            message: format!(
                "Unapplied interest credit ({}¢) exceeds remaining principal and set-aside ({}¢) on payoff date {}; {}¢ could not be applied against principal (record a cash refund if due).",
                raw_cr,
                prin_and_sa,
                date.to_iso(),
                raw_cr - applied_cr
            ),
        });
    }
}

pub(super) fn mark_due_bills_paid_through(
    b_list: &mut [ServicingBill],
    bd_list: &[(Ymd, Ymd)],
    cd: Ymd,
) {
    for (b, &(_, due_y)) in b_list.iter_mut().zip(bd_list.iter()) {
        if due_y <= cd {
            b.remaining_due_cents = 0;
            b.days_past_due = 0;
            b.status = "PAID".into();
        }
    }
}

/// The first day and all due dates of the loan as signed. After a hand-over `start` and `due_dates` only know the rest of it;
/// `opening` has what came before.
pub(super) fn whole_loan_dates(input: &ServicingLoanInput, start: Ymd, due_dates: impl Iterator<Item = Ymd>) -> (Ymd, Vec<Ymd>) {
    let Some(op) = input.opening.as_ref() else {
        return (start, due_dates.collect());
    };
    let first = op.signed_start_date.as_deref().and_then(Ymd::parse).unwrap_or(start);
    let earlier = op.earlier_due_dates.iter().filter_map(|d| Ymd::parse(d));
    let all: std::collections::BTreeSet<Ymd> = earlier.chain(due_dates).collect();
    (first, all.into_iter().collect())
}

/// The refund of the origination fee when the loan is paid off on `as_of`.
pub(crate) fn calc_origination_fee_rebate(
    input: &ServicingLoanInput,
    start: Ymd,
    due_dates: impl Iterator<Item = Ymd>,
    as_of: Ymd,
) -> Result<i64, String> {
    let (method, origination_fee_cents, rounding_mode) =
        (input.origination_fee_rebate_method, input.origination_fee_cents, input.rounding_mode);
    if method == OriginationFeeRebateMethod::None || origination_fee_cents <= 0 {
        return Ok(0);
    }
    let (start, due_dates) = whole_loan_dates(input, start, due_dates);
    let Some(&mat) = due_dates.last() else {
        return Ok(0);
    };
    if as_of >= mat {
        return Ok(0);
    }
    if as_of <= start {
        return Ok(origination_fee_cents);
    }
    match method {
        OriginationFeeRebateMethod::None => Ok(0),
        OriginationFeeRebateMethod::ProRataTime => {
            let total_days = start.days_between(mat);
            if total_days <= 0 {
                return Ok(0);
            }
            let rem_days = as_of.days_between(mat).clamp(0, total_days);
            let num = (origination_fee_cents as i128)
                .checked_mul(rem_days as i128)
                .ok_or_else(|| "originationFeeRebateCents overflow".to_string())?;
            i128_to_i64_checked(
                round_rational(num, total_days as i128, rounding_mode),
                "originationFeeRebateCents",
            )
            .map(|v| v.clamp(0, origination_fee_cents))
        }
        OriginationFeeRebateMethod::RuleOf78 => {
            let n = due_dates.len() as i128;
            if n <= 0 {
                return Ok(0);
            }
            let k = due_dates.iter().filter(|&&d| d > as_of).count() as i128;
            if k <= 0 {
                return Ok(0);
            }
            if k >= n {
                return Ok(origination_fee_cents);
            }
            let num = (origination_fee_cents as i128)
                .checked_mul(k)
                .and_then(|v| v.checked_mul(k + 1))
                .ok_or_else(|| "originationFeeRebateCents overflow".to_string())?;
            let den = n * (n + 1);
            i128_to_i64_checked(round_rational(num, den, rounding_mode), "originationFeeRebateCents")
                .map(|v| v.clamp(0, origination_fee_cents))
        }
    }
}

pub(super) fn can_use_payoff_fast_path(input: &ServicingLoanInput, from: Ymd, through: Ymd) -> bool {
    if input.small_balance_cents != 0
        || input.credit_unused_days_on_payoff.is_on()
        || input.late_fee_rule.is_some()
        || !input.changes.is_empty()
        || !input.rate_overrides.is_empty()
        || !input.interest_adjustments.is_empty()
        || input.opening.as_ref().is_some_and(|o| o.unpaid_interest_cents < 0)
        || (input.origination_fee_rebate_method != OriginationFeeRebateMethod::None
            && input.origination_fee_cents > 0)
    {
        return false;
    }
    for d in &input.deposits {
        if d.is_adhoc_refund
            || !d.refunds.is_empty()
            || date_str_in_window(&d.effective_date, from, through)
            || date_opt_in_window(&d.returned_date, from, through)
        {
            return false;
        }
    }
    for f in &input.fees {
        if date_str_in_window(&f.effective_date, from, through)
            || date_opt_in_window(&f.waived_date, from, through)
        {
            return false;
        }
    }
    for bm in &input.balance_modifications {
        if date_str_in_window(&bm.effective_date, from, through) {
            return false;
        }
    }
    for ia in &input.interest_adjustments {
        if date_str_in_window(&ia.effective_date, from, through) {
            return false;
        }
    }
    true
}

/// The loan is paid off: no later bill comes due, so its per-term fee is never charged.
pub(super) fn drop_bill_fees_after_payoff(
    bills: &mut [ServicingBill],
    bill_dates: &[(Ymd, Ymd)],
    paid_off: Ymd,
    fees_count_toward_delinquency: bool,
) {
    for (b, &(_, due_ymd)) in bills.iter_mut().zip(bill_dates.iter()) {
        if due_ymd > paid_off {
            let unpaid = (b.scheduled_fees_cents - b.paid_fees_cents).max(0);
            if unpaid > 0 {
                b.scheduled_fees_cents -= unpaid;
                if fees_count_toward_delinquency {
                    b.total_due_cents = (b.total_due_cents - unpaid).max(b.total_paid_cents);
                    b.remaining_due_cents = b.total_due_cents - b.total_paid_cents;
                }
            }
        }
    }
}

pub(super) fn sum_unpaid_fees_at(
    as_of: Ymd,
    bills: &[ServicingBill],
    bill_dates: &[(Ymd, Ymd)],
    dated_fees: &[DatedFeeState],
) -> Result<i64, String> {
    let mut unpaid = 0i64;
    for (b, &(_, due_ymd)) in bills.iter().zip(bill_dates.iter()) {
        if due_ymd <= as_of {
            unpaid = checked_add_i64(
                unpaid,
                (b.scheduled_fees_cents - b.paid_fees_cents).max(0),
                "unpaidFeesCents",
            )?;
        }
    }
    for df in dated_fees {
        if df.effective_date <= as_of && df.waived_date.is_none_or(|w| as_of < w) {
            unpaid = checked_add_i64(
                unpaid,
                (df.amount_cents - df.paid_cents).max(0),
                "unpaidFeesCents",
            )?;
        }
    }
    Ok(unpaid)
}

pub(super) fn has_late_entered_event(loan: &ServicingLoanInput, prev_close: Ymd, entered_through: Ymd) -> bool {
    if entered_through <= prev_close {
        return false;
    }
    let is_late = |opt: &Option<String>| -> bool {
        match opt {
            Some(s) if !s.trim().is_empty() => match Ymd::parse(s) {
                Some(d) => d > prev_close,
                None => true, // Fail closed on unparseable enteredDate.
            },
            _ => false,
        }
    };
    for d in &loan.deposits {
        if is_late(&d.entered_date) || is_late(&d.return_entered_date) {
            return true;
        }
        if d.refunds.iter().any(|r| is_late(&r.entered_date)) {
            return true;
        }
    }
    for f in &loan.fees {
        if is_late(&f.entered_date) || is_late(&f.waive_entered_date) {
            return true;
        }
    }
    if loan.balance_modifications.iter().any(|b| is_late(&b.entered_date)) {
        return true;
    }
    if loan.interest_adjustments.iter().any(|a| is_late(&a.entered_date)) {
        return true;
    }
    if loan.rate_overrides.iter().any(|r| is_late(&r.entered_date)) {
        return true;
    }
    for ch in &loan.changes {
        let ent = match ch {
            ServicingChange::Skip { entered_date, .. }
            | ServicingChange::DueDate { entered_date, .. }
            | ServicingChange::Payment { entered_date, .. }
            | ServicingChange::Rate { entered_date, .. }
            | ServicingChange::Term { entered_date, .. }
            | ServicingChange::AccrualSuspend { entered_date, .. }
            | ServicingChange::AccrualResume { entered_date, .. }
            | ServicingChange::Forgive { entered_date, .. }
            | ServicingChange::ReAge { entered_date, .. }
            | ServicingChange::Cancel { entered_date, .. }
            | ServicingChange::AddToPrincipal { entered_date, .. }
            | ServicingChange::SetAside { entered_date, .. }
            | ServicingChange::Modify { entered_date, .. }
            | ServicingChange::Frequency { entered_date, .. } => entered_date,
        };
        if is_late(ent) {
            return true;
        }
    }
    false
}

pub(super) fn validate_amounts_asked(input: &ServicingLoanInput) -> Result<(), String> {
    if input.amounts_asked.is_empty() {
        return Ok(());
    }
    let effective_start = input
        .opening
        .as_ref()
        .map(|o| o.as_of.as_str())
        .unwrap_or(&input.start_date);
    let eff_start_y = Ymd::parse(effective_start)
        .ok_or_else(|| format!("Invalid loan start/opening date: {}", effective_start))?;
    for a in &input.amounts_asked {
        let d = Ymd::parse(&a.date)
            .ok_or_else(|| format!("Invalid amountsAsked date: {}", a.date))?;
        if d < eff_start_y {
            return Err(format!(
                "amountsAsked date {} precedes loan start date {}",
                a.date, effective_start
            ));
        }
        if !(0..=MAX_MONETARY_CENTS).contains(&a.amount_cents) {
            return Err(format!(
                "amountsAsked amount on {} must be 0..{}",
                a.date, MAX_MONETARY_CENTS
            ));
        }
        if let Some(t) = &a.due_date {
            Ymd::parse(t)
                .filter(|u| *u >= d)
                .ok_or_else(|| format!("Invalid amountsAsked dueDate: {}", t))?;
        }
    }
    Ok(())
}

/// Rebuilds the loan on each `amountsAsked` date, before that day's payments, and compares (#154).
pub(super) fn check_amounts_asked(input: &ServicingLoanInput) -> Result<Vec<ServicingAmountAskedCheck>, String> {
    let snapshot = Ymd::parse(&input.snapshot_date);
    let mut out = Vec::new();
    for a in &input.amounts_asked {
        let d = Ymd::parse(&a.date)
            .ok_or_else(|| format!("Invalid amountsAsked date: {}", a.date))?;
        let until = match &a.due_date {
            Some(t) => Ymd::parse(t)
                .filter(|u| *u >= d)
                .ok_or_else(|| format!("Invalid amountsAsked dueDate: {}", t))?,
            None => d,
        };
        if snapshot.is_some_and(|s| d > s) {
            continue;
        }
        let mut day = input.clone();
        day.amounts_asked.clear();
        if day.late_fee_rule.as_ref().is_some_and(|r| !r.apply_to_loan) {
            day.late_fee_rule = None;
        }
        day.include = Some(vec![
            ServicingReportSection::Highlights,
            ServicingReportSection::Summary,
            ServicingReportSection::Bills,
            ServicingReportSection::FeeLedger,
        ]);
        day.snapshot_date = a.date.clone();
        day.deposits
            .retain(|p| Ymd::parse(&p.effective_date).is_some_and(|e| e < d));
        let r = evaluate_servicing_loan_inner(&day, true, None, None, None, &[])?;
        let expected = if r.highlights.is_paid_in_full {
            0
        } else {
            let open: i64 = r
                .bills
                .iter()
                .filter(|b| Ymd::parse(&b.due_date).is_some_and(|e| e <= until))
                .map(|b| b.remaining_due_cents)
                .fold(0i64, i64::saturating_add);
            let raw = checked_add_i64(open, r.summary.unpaid_fees_cents, "amountsAskedExpectedCents")?;
            if until == d {
                raw.min(r.summary.payoff_quote_cents)
            } else {
                raw
            }
        };
        let difference = checked_sub_i64(a.amount_cents, expected, "amountsAskedDifferenceCents")?;
        let late_fees_paid: i64 = r.fee_ledger.iter().map(|f| f.paid_cents).sum();
        let counted_twice = late_fees_paid - r.summary.late_fee_credit_cents;
        let cause = (!input.fees_count_toward_delinquency
            && difference < 0
            && counted_twice > 0
            && -difference == counted_twice)
            .then(|| "LATE_FEE_COUNTED_ON_BILL".into());
        out.push(ServicingAmountAskedCheck {
            id: a.id.clone(),
            date: a.date.clone(),
            due_date: a.due_date.clone(),
            asked_cents: a.amount_cents,
            expected_cents: expected,
            difference_cents: difference,
            status: match difference.signum() {
                0 => "MATCHES",
                1 => "TOO_HIGH",
                _ => "TOO_LOW",
            }
            .into(),
            cause,
        });
    }
    Ok(out)
}


pub(super) fn is_364_freq(f: PaymentFrequency) -> bool {
    matches!(f, PaymentFrequency::Weekly | PaymentFrequency::BiWeekly)
}

pub(super) fn non_slice_credits_for(
    b_list: &[ServicingBill],
    bill_gap_credits: &[BillGapCreditRecord],
) -> Vec<i64> {
    let mut out: Vec<i64> = b_list.iter().map(|b| b.late_fee_credit_cents.max(0)).collect();
    for rec in bill_gap_credits {
        if !rec.is_fee {
            if let Some(bi) = b_list.iter().position(|b| b.bill_no == rec.bill_no) {
                let add = rec.ci.saturating_add(rec.cp).saturating_add(rec.cf).max(0);
                out[bi] = out[bi].saturating_add(add);
            }
        }
    }
    out
}

/// Unbilled principal basis for `MONTHLY_ON_BALANCE` interest calculations.
#[inline]
pub(super) fn mob_unbilled_principal(principal_cents: i64, open_billed_principal_cents: i64) -> i64 {
    (principal_cents - open_billed_principal_cents).max(0)
}

/// An option that is set although the billing model of the loan does not use it. It would change no number, so it is refused
/// (`docs/QA.md`, law 10). A value that is the default is accepted in every model, and so is an early window of 0 days.
pub(crate) fn option_without_effect(input: &ServicingLoanInput) -> Option<String> {
    let is_window = |days: Option<u32>| days.is_some_and(|d| d > 0);
    let only = |models: &str, options: &[(bool, &str)]| {
        let (_, name) = options.iter().find(|(is_set, _)| *is_set)?;
        Some(format!("{name} changes nothing in this loan: only {models} uses it. Leave it out"))
    };
    let monthly = [
        (is_window(input.early_payment_window_days), "earlyPaymentWindowDays"),
        (input.partial_months.period_length_is_by_days() || input.partial_months.extra_principal_is_by_days(), "partialMonths"),
        (input.credit_unused_days_on_payoff.is_on(), "creditUnusedDaysOnPayoff"),
        (input.deposits.iter().any(|d| is_window(d.early_payment_window_days)), "deposits[].earlyPaymentWindowDays"),
        (input.deposits.iter().any(|d| d.extra_principal_rule.is_some()), "deposits[].extraPrincipalRule"),
    ];
    let daily = [(input.interest_rounding_rule != DsiInterestRoundingRule::PerPayment, "interestRoundingRule")];
    let amortized =
        [(input.allocation_strategy == AllocationStrategy::EqualDistribution, "allocationStrategy 'EQUAL_DISTRIBUTION'")];
    let (is_monthly, is_daily) = (
        input.billing_model == BillingModel::MonthlyOnBalance,
        input.billing_model == BillingModel::DailySimpleInterest,
    );
    let not_used = (!is_monthly).then(|| only("MONTHLY_ON_BALANCE", &monthly)).flatten()
        .or_else(|| (!is_daily).then(|| only("DAILY_SIMPLE_INTEREST", &daily)).flatten())
        .or_else(|| (is_monthly || is_daily).then(|| only("AMORTIZED", &amortized)).flatten());
    not_used.or_else(|| match (input.allocation_strategy == AllocationStrategy::CustomOrder, input.custom_waterfall.is_empty()) {
        (true, true) => Some("allocationStrategy 'CUSTOM_ORDER' needs customWaterfall".into()),
        (false, false) => Some("customWaterfall changes nothing without allocationStrategy 'CUSTOM_ORDER'".into()),
        _ => None,
    })
}

/// The loan with the options that its billing model does not use back at their default. `compareInterestMethods` runs one
/// loan with two models, so the loan may have options that only one of them uses.
pub(crate) fn drop_options_without_effect(input: &mut ServicingLoanInput) {
    if input.billing_model != BillingModel::MonthlyOnBalance {
        input.early_payment_window_days = None;
        input.partial_months = PartialMonthRule::Whole;
        input.credit_unused_days_on_payoff = UnusedDaysCredit::None;
        input.regular_payments_count_from = RegularPaymentCountRule::Received;
        for d in &mut input.deposits {
            d.early_payment_window_days = None;
            d.extra_principal_rule = None;
        }
    }
    if input.billing_model != BillingModel::DailySimpleInterest {
        input.interest_rounding_rule = DsiInterestRoundingRule::PerPayment;
    }
    if input.billing_model != BillingModel::Amortized && input.allocation_strategy == AllocationStrategy::EqualDistribution {
        input.allocation_strategy = AllocationStrategy::Fifo;
    }
}
