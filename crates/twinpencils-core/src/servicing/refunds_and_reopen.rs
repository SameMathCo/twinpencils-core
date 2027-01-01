use super::helpers::*;
use super::rate_timeline::*;
use super::types::*;
use crate::calendar::{encode_us30_anchor, DayCountConvention};
use crate::date::Ymd;
use crate::rounding::{round_rational, RoundingMode};
use crate::{checked_add_i64, checked_sub_i64, i128_to_i64_checked};
use std::collections::{HashMap, HashSet};

/// A paid-off loan that a refund opened again. The next refund goes on with it as long as nothing else happens in between (#279).
#[derive(Clone, Copy)]
pub(super) struct RefundChain {
    pub(super) paid_off_on: Ymd,
    pub(super) last_refund: Ymd,
    /// Balance changes booked before the first refund.
    pub(super) changes_seen: usize,
    /// `AMORTIZED`: interest owed on the day of the last refund.
    pub(super) interest: i64,
}

/// Unified post-payoff reopening rule across DSI, MONTHLY_ON_BALANCE, and AMORTIZED
/// (#147 Example A, #145 Small #16/#17/#18/#19):
/// 1. Consolidates any payment slices spilled onto bills strictly after the settlement bill back onto `own_idx`.
/// 2. Collapses interim bills with `bi > own_idx && due <= reopen_d` to `$0.00` (`PAID`).
/// 3. Rebuilds open bills strictly after `reopen_d` from `reopen_prin`/`reopen_int` (`openingBalanceCents = 0`
///    and `balanceModCents = reopen_prin` for `balanceModifications`, or `openingBalanceCents = reopen_prin`
///    for `#147` cash refunds), ensuring the reopened balance is billed on the very next scheduled bill.
#[allow(clippy::too_many_arguments)]
pub(super) fn rebuild_reopened_bills_after_payoff(
    settled_on: Ymd,
    reopen_d: Ymd,
    reopen_prin: i64,
    reopen_int: i64,
    from_bal_mod: bool,
    paid_ahead_reopen: bool,
    active_reg_pmt: i64,
    billing_model: BillingModel,
    convention: DayCountConvention,
    rounding_mode: RoundingMode,
    use_anchor_for_conv: bool,
    effective_first_anchor: u8,
    base_rate_m: i64,
    rate_overrides_m: &[(Ymd, i64)],
    anchor_schedule: &[(Ymd, u8)],
    period_anchor_days: &[u8],
    period_freqs: &[PaymentFrequency],
    period_sm_pairs: &[[u8; 2]],
    active_freq: PaymentFrequency,
    active_sm_pair: [u8; 2],
    mob_period_by_days: bool,
    bills: &mut [ServicingBill],
    bill_dates: &[(Ymd, Ymd)],
    traces: &mut [DepositAllocationTrace],
    bill_reopen_due_floor: &mut Vec<Option<Ymd>>,
    rate_timeline: &EffectiveRateTimeline,
) -> Result<(), String> {
    if bills.is_empty() || bill_dates.is_empty() || (reopen_prin <= 0 && reopen_int <= 0) {
        return Ok(());
    }
    if bill_reopen_due_floor.len() < bills.len() {
        bill_reopen_due_floor.resize(bills.len(), None);
    }
    // Own period bill for the payoff deposit.
    let own_idx = bill_dates
        .iter()
        .position(|&(_, d)| d >= settled_on)
        .unwrap_or(bills.len().saturating_sub(1));
    for b in bills.iter_mut().skip(own_idx) {
        b.reopened = None;
    }
    let own_bill_no = bills[own_idx].bill_no;
    let own_due_iso = bills[own_idx].due_date.clone();
    // Under paid-ahead (`!convertExcessToPrincipal`), money the lender keeps continues covering subsequent bills (#153).
    let per_bill = active_reg_pmt.max(1);
    let kept: i64 = if !paid_ahead_reopen || from_bal_mod {
        0
    } else {
        bills[own_idx..].iter().map(|b| b.total_paid_cents).sum()
    };
    let first_open = own_idx + (kept / per_bill) as usize;
    let part_paid = kept % per_bill;

    // 1. Consolidate payment slices spilled onto bills strictly after `own_idx` back onto `own_idx`.
    let mut moved_fees = 0i64;
    let mut moved_int = 0i64;
    let mut moved_prin = 0i64;
    let mut moved_lfc = 0i64;
    let mut moved_slices: Vec<BillPaymentSlice> = Vec::new();
    let mut moved_bill_nos: Vec<u32> = Vec::new();
    for b in bills.iter_mut().skip(own_idx + 1) {
        if b.total_paid_cents > 0 || !b.payments.is_empty() || b.late_fee_credit_cents > 0 {
            moved_bill_nos.push(b.bill_no);
            moved_fees += b.paid_fees_cents;
            moved_int += b.paid_interest_cents;
            moved_prin += b.paid_principal_cents;
            moved_lfc += b.late_fee_credit_cents;
            moved_slices.append(&mut b.payments);
            b.paid_fees_cents = 0;
            b.paid_interest_cents = 0;
            b.paid_principal_cents = 0;
            b.late_fee_credit_cents = 0;
            b.total_paid_cents = 0;
            b.split_payment = false;
        }
    }
    if !moved_bill_nos.is_empty() {
        let own = &mut bills[own_idx];
        own.paid_fees_cents = checked_add_i64(own.paid_fees_cents, moved_fees, "reopenOwnPaidFees")?;
        own.paid_interest_cents = checked_add_i64(own.paid_interest_cents, moved_int, "reopenOwnPaidInt")?;
        own.paid_principal_cents = checked_add_i64(own.paid_principal_cents, moved_prin, "reopenOwnPaidPrin")?;
        own.late_fee_credit_cents = checked_add_i64(own.late_fee_credit_cents, moved_lfc, "reopenOwnLateFeeCredit")?;
        own.total_paid_cents = checked_add_i64(
            checked_add_i64(own.paid_fees_cents, own.paid_interest_cents, "reopenOwnTotalPaid")?,
            own.paid_principal_cents,
            "reopenOwnTotalPaid",
        )?;
        for sl in moved_slices {
            if let Some(ex) = own.payments.iter_mut().find(|p| p.deposit_id == sl.deposit_id) {
                ex.allocated_fees_cents += sl.allocated_fees_cents;
                ex.allocated_interest_cents += sl.allocated_interest_cents;
                ex.allocated_principal_cents += sl.allocated_principal_cents;
                ex.total_cents += sl.total_cents;
            } else {
                own.payments.push(sl);
            }
        }
        own.split_payment = own.payments.len() > 1;
        for t in traces.iter_mut() {
            let mut add_f = 0i64;
            let mut add_i = 0i64;
            let mut add_p = 0i64;
            t.bill_allocations.retain(|a| {
                if moved_bill_nos.contains(&a.bill_no) {
                    add_f += a.allocated_fees_cents;
                    add_i += a.allocated_interest_cents;
                    add_p += a.allocated_principal_cents;
                    false
                } else {
                    true
                }
            });
            if add_f + add_i + add_p > 0 {
                t.bills_touched.retain(|no| !moved_bill_nos.contains(no));
                if !t.bills_touched.contains(&own_bill_no) {
                    t.bills_touched.push(own_bill_no);
                }
                if let Some(ex) = t.bill_allocations.iter_mut().find(|a| a.bill_no == own_bill_no) {
                    ex.allocated_fees_cents += add_f;
                    ex.allocated_interest_cents += add_i;
                    ex.allocated_principal_cents += add_p;
                    ex.total_cents += add_f + add_i + add_p;
                    ex.bill_remaining_after_cents = 0;
                } else {
                    t.bill_allocations.push(DepositBillAllocation {
                        bill_no: own_bill_no,
                        due_date: own_due_iso.clone(),
                        allocated_fees_cents: add_f,
                        allocated_interest_cents: add_i,
                        allocated_principal_cents: add_p,
                        total_cents: add_f + add_i + add_p,
                        bill_remaining_after_cents: 0,
                    });
                }
            }
        }
    }
    // Settle `own_idx` cleanly at its paid totals.
    {
        let own = &mut bills[own_idx];
        own.scheduled_fees_cents = own.paid_fees_cents;
        own.scheduled_interest_cents = own.paid_interest_cents;
        own.scheduled_principal_cents = own.paid_principal_cents;
        own.total_due_cents = own.total_paid_cents;
        own.remaining_due_cents = 0;
        own.closing_balance_cents = 0;
        own.days_past_due = 0;
        own.status = "PAID".into();
    }
    // Settle any earlier bill whose cash was partially reversed by a post-payoff refund (#153 Part D),
    // or whose scheduled principal exceeded paid principal due to perTermFees priority (#196 Small #6).
    for b in bills[..own_idx]
        .iter_mut()
        .filter(|b| b.remaining_due_cents == 0)
    {
        if b.total_paid_cents < b.total_due_cents {
            b.scheduled_fees_cents = b.paid_fees_cents;
            b.scheduled_interest_cents = b.paid_interest_cents;
            b.scheduled_principal_cents = b.paid_principal_cents;
            b.total_due_cents = b.total_paid_cents;
        } else if b.paid_principal_cents < b.scheduled_principal_cents && b.paid_fees_cents > 0 {
            b.scheduled_principal_cents = b.paid_principal_cents;
        }
    }

    // 2. Collapse interim bills strictly after `own_idx` and due `<= reopen_d`.
    for bi in (own_idx + 1)..bills.len() {
        if bill_dates[bi].1 <= reopen_d {
            let b = &mut bills[bi];
            b.opening_balance_cents = 0;
            b.balance_mod_cents = 0;
            b.scheduled_fees_cents = 0;
            b.scheduled_interest_cents = 0;
            b.scheduled_principal_cents = 0;
            b.total_due_cents = 0;
            b.remaining_due_cents = 0;
            b.closing_balance_cents = 0;
            b.days_past_due = 0;
            b.status = "PAID".into();
        }
    }

    // 3. Rebuild open bills strictly after `reopen_d`.
    if let Some(fri) = bill_dates.iter().position(|&(_, d)| d > reopen_d) {
        let mut prev_d = reopen_d;
        let mut bal = reopen_prin;
        let mut rem_int = reopen_int;
        let last_idx = bills.len() - 1;
        for bi in fri..bills.len() {
            let due_d = bill_dates[bi].1;
            let pf = period_freqs.get(bi).copied().unwrap_or(active_freq);
            let ppy = pf.periods_per_year_u32();
            let anc = period_anchor_days.get(bi).copied().unwrap_or(effective_first_anchor);
            let anc_opt = if convention == DayCountConvention::Thirty360Us {
                Some(encode_us30_anchor(anc, anc >= 30))
            } else if use_anchor_for_conv {
                Some(anc)
            } else {
                None
            };
            let b = &mut bills[bi];
            let keep_own_paid = bi == own_idx && b.total_paid_cents > 0;
            if !keep_own_paid {
                if bi == fri && from_bal_mod {
                    b.opening_balance_cents = 0;
                    b.balance_mod_cents = reopen_prin;
                } else {
                    b.opening_balance_cents = bal;
                    b.balance_mod_cents = 0;
                }
            } else if from_bal_mod {
                b.balance_mod_cents = reopen_prin;
            }
            // Kept money that covers this bill and the ones after it (#153, #291).
            // AMORTIZED can't carry it in paidAheadCents: a next run would pay scheduled interest with it,
            // and this money only lowered principal.
            let covers = if billing_model == BillingModel::Amortized || kept <= 0 {
                0
            } else {
                let spent_before = per_bill.saturating_mul(bi.saturating_sub(own_idx) as i64);
                let max_remaining = per_bill.saturating_mul(last_idx.saturating_sub(bi) as i64);
                kept.saturating_sub(spent_before).clamp(0, max_remaining)
            };
            let mut reopened = ReopenedBill {
                settled_cents: b.total_paid_cents.saturating_sub(covers.min(per_bill)),
                opening_balance_cents: if bi == fri && from_bal_mod {
                    0
                } else {
                    bal.saturating_add(covers)
                },
                interest_cents: 0,
                shown_opening_cents: b.opening_balance_cents,
            };
            b.reopened = Some(reopened);
            if bal == 0 && rem_int == 0 {
                if !keep_own_paid {
                    b.scheduled_fees_cents = 0;
                    b.scheduled_interest_cents = 0;
                    b.scheduled_principal_cents = 0;
                    b.total_due_cents = 0;
                    b.remaining_due_cents = 0;
                    b.closing_balance_cents = 0;
                    b.days_past_due = 0;
                    b.status = "PAID".into();
                }
                continue;
            }
            let p_int = if bal > 0 && due_d > prev_d {
                let pair = period_sm_pairs.get(bi).copied().unwrap_or(active_sm_pair);
                let is_whole = pf.is_whole_period(prev_d, due_d, anc, pair);
                // A balance that returns inside a period earns day-count interest from the refund date, not a full month (#153 Part C).
                let from_period_start = Ymd::parse(&b.period_start).is_some_and(|ps| prev_d == ps);
                if billing_model == BillingModel::MonthlyOnBalance
                    && (is_whole || (!mob_period_by_days && from_period_start))
                {
                    let rate_at_start = rate_overrides_m
                        .iter()
                        .rev()
                        .find(|&&(rd, _)| rd <= prev_d)
                        .map(|&(_, r)| r)
                        .unwrap_or(base_rate_m);
                    let num = (bal as i128).saturating_mul(rate_at_start as i128);
                    let den = (ppy as i128) * 1_000_000i128;
                    i128_to_i64_checked(round_rational(num, den, rounding_mode), "reopenMobInt")?
                } else {
                    let wps_ro = (billing_model == BillingModel::MonthlyOnBalance)
                        .then(|| {
                            Ymd::parse(&b.period_start).and_then(|ps| {
                                let eff_start = if settled_on > ps { settled_on } else { ps };
                                mob_whole_period_share_at(
                                    eff_start,
                                    due_d,
                                    ps,
                                    due_d,
                                    pf,
                                    anc,
                                    pair,
                                    false,
                                    rate_timeline.has_suspension_in(ps, due_d),
                                    false,
                                )
                            })
                        })
                        .flatten();
                    mob_accrue_across_rates_and_anchors(
                        bal,
                        prev_d,
                        due_d,
                        base_rate_m,
                        rate_overrides_m,
                        convention,
                        rounding_mode,
                        anc_opt,
                        anchor_schedule,
                        ppy,
                        wps_ro,
                        None,
                        None,
                    )?
                    .0
                }
            } else {
                0
            };
            let tot_i = checked_add_i64(p_int, rem_int, "reopenTotInt")?;
            reopened.interest_cents = tot_i;
            b.reopened = Some(reopened);
            if bi < first_open && bi != last_idx {
                rem_int = tot_i;
                if !keep_own_paid {
                    b.scheduled_fees_cents = 0;
                    b.scheduled_interest_cents = 0;
                    b.scheduled_principal_cents = 0;
                    b.total_due_cents = 0;
                    b.remaining_due_cents = 0;
                    b.days_past_due = 0;
                    b.status = "PAID".into();
                }
                b.closing_balance_cents = bal;
                prev_d = due_d;
                continue;
            }
            let (int_c, prin_c) = if bi == last_idx {
                (tot_i, bal)
            } else {
                let asked = if paid_ahead_reopen && bi == first_open {
                    (per_bill - part_paid).max(1)
                } else {
                    per_bill
                };
                let target = asked.min(checked_add_i64(bal, tot_i, "reopenNeed")?);
                let ic = tot_i.min(target);
                let pc = (target - ic).min(bal);
                (ic, pc)
            };
            rem_int = (tot_i - int_c).max(0);
            let td = checked_add_i64(int_c, prin_c, "reopenTotalDue")?;
            if keep_own_paid {
                b.scheduled_interest_cents = checked_add_i64(b.scheduled_interest_cents, int_c, "reopenOwnInt")?;
                b.scheduled_principal_cents = checked_add_i64(b.scheduled_principal_cents, prin_c, "reopenOwnPrin")?;
                b.total_due_cents = checked_add_i64(b.total_due_cents, td, "reopenOwnTotal")?;
                b.remaining_due_cents = td;
                b.closing_balance_cents = (bal - prin_c).max(0);
            } else {
                b.scheduled_fees_cents = 0;
                b.scheduled_interest_cents = int_c;
                b.scheduled_principal_cents = prin_c;
                b.total_due_cents = td;
                b.remaining_due_cents = td;
                b.closing_balance_cents = (bal - prin_c).max(0);
            }
            b.days_past_due = 0;
            b.status = "UPCOMING".into();
            bal = (bal - prin_c).max(0);
            prev_d = due_d;
        }
    } else if !bills.is_empty() {
        let last_i = bills.len() - 1;
        // #244: Settle every partially reversed bill at its actual paid totals first (matching the
        // pre-maturity branch above, #153 Part D), so the reopened amount on the final bill is not
        // also left open on an earlier bill whose parts no longer add up.
        for b in bills.iter_mut() {
            if b.total_paid_cents < b.total_due_cents {
                b.scheduled_fees_cents = b.paid_fees_cents;
                b.scheduled_interest_cents = b.paid_interest_cents;
                b.scheduled_principal_cents = b.paid_principal_cents;
                b.total_due_cents = b.total_paid_cents;
                b.remaining_due_cents = 0;
                b.days_past_due = 0;
                b.status = "PAID".into();
            }
        }
        let last_b = &mut bills[last_i];
        let add_tot = checked_add_i64(reopen_prin, reopen_int, "reopenPostMatTotal")?;
        if from_bal_mod {
            last_b.balance_mod_cents = checked_add_i64(last_b.balance_mod_cents, reopen_prin, "reopenPostMatMod")?;
        }
        last_b.scheduled_interest_cents = checked_add_i64(last_b.scheduled_interest_cents, reopen_int, "reopenPostMatInt")?;
        last_b.scheduled_principal_cents = checked_add_i64(last_b.scheduled_principal_cents, reopen_prin, "reopenPostMatPrin")?;
        last_b.total_due_cents = checked_add_i64(last_b.total_due_cents, add_tot, "reopenPostMatDue")?;
        last_b.remaining_due_cents = checked_add_i64(last_b.remaining_due_cents, add_tot, "reopenPostMatRem")?;
        bill_reopen_due_floor[last_i] = Some(
            bill_reopen_due_floor[last_i].map_or(reopen_d, |e| e.max(reopen_d)),
        );
    }
    Ok(())
}

/// One part of a bill or of a payment (#163).
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PaymentPart {
    Fees,
    Interest,
    Principal,
}

/// Where a forward cash refund takes money from, one step at a time (#163).
#[derive(Clone, Copy)]
pub(super) enum RefundStep {
    /// Principal this payment paid on top of its bills.
    OnTopOfBills(usize),
    /// Principal paid only because another payment exceeded its bill (`convertExcessToPrincipal`).
    ExcessToPrincipal(usize),
    /// One part of what this payment paid on one bill.
    Bill(usize, usize, PaymentPart),
    /// Added interest this payment paid with money that would have paid this bill (#167, #182).
    AddedInterest(usize, usize),
    /// Interest carried in from before a hand-off / added interest, and dated fees.
    OutsideBills(usize),
}

/// Order in which a forward cash refund reverses cash (#147, #163): the last thing the money did goes first.
#[allow(clippy::too_many_arguments)]
pub(super) fn refund_steps(
    loan: &ServicingLoanInput,
    ref_date: Ymd,
    was_paid_off: bool,
    refunded: &[usize],
    others: &[usize],
    traces: &[DepositAllocationTrace],
    bills: &[ServicingBill],
    bill_dates: &[(Ymd, Ymd)],
    bill_gap_credits: &[BillGapCreditRecord],
) -> Vec<RefundStep> {
    let deposit = |ti: usize| loan.deposits.iter().find(|d| d.id == traces[ti].deposit_id);
    let parts_back = |ti: usize| {
        let order = deposit(ti).map_or_else(Vec::new, |d| payment_order(loan, d));
        let mut parts: Vec<PaymentPart> = Vec::new();
        let named = order.iter().rev().map(|b| match b.as_str() {
            "FEES" => PaymentPart::Fees,
            "INTEREST" => PaymentPart::Interest,
            _ => PaymentPart::Principal,
        });
        for part in named.chain([
            PaymentPart::Principal,
            PaymentPart::Interest,
            PaymentPart::Fees,
        ]) {
            if !parts.contains(&part) {
                parts.push(part);
            }
        }
        parts
    };
    let last_due = bill_dates.last().map(|&(_, d)| d.to_iso()).unwrap_or_default();
    let payments: Vec<usize> = refunded.iter().chain(others).copied().collect();
    let mut steps: Vec<RefundStep> = refunded
        .iter()
        .map(|&ti| RefundStep::OnTopOfBills(ti))
        .collect();
    // Unearned cash sitting on bills not yet due reverses before stealing excess principal from
    // earlier payments (which may already have been absorbed by a MODIFY or RATE RECALCULATE).
    if !was_paid_off {
        for bi in (0..bill_dates.len()).rev().filter(|&bi| bill_dates[bi].1 > ref_date) {
            for &ti in &payments {
                steps.extend(
                    parts_back(ti)
                        .into_iter()
                        .map(|part| RefundStep::Bill(ti, bi, part)),
                );
                steps.push(RefundStep::AddedInterest(ti, bi));
            }
        }
    }
    // A payment meant explicitly for principal only stays untouched while other excess principal reverses.
    let for_principal_only = |ti: usize| {
        deposit(ti)
            .is_some_and(|d| !d.apply_to.is_empty() && d.apply_to.iter().all(|b| b == "PRINCIPAL"))
    };
    steps.extend(
        others
            .iter()
            .filter(|&&ti| !for_principal_only(ti))
            .map(|&ti| RefundStep::ExcessToPrincipal(ti)),
    );
    for &ti in &payments {
        steps.push(RefundStep::OnTopOfBills(ti));
        // #182: Include bills credited only via added-interest bill-gap credits so refunds after
        // the credited bill's due date still unwind that credit newest-bill-first.
        let mut bills_back: Vec<usize> = traces[ti]
            .bill_allocations
            .iter()
            .filter_map(|a| bills.iter().position(|b| b.bill_no == a.bill_no))
            .collect();
        for r in bill_gap_credits
            .iter()
            .filter(|r| !r.is_fee && r.deposit_id == traces[ti].deposit_id)
        {
            if let Some(bi) = bills.iter().position(|b| b.bill_no == r.bill_no) {
                if !bills_back.contains(&bi) {
                    bills_back.push(bi);
                }
            }
        }
        bills_back.sort_unstable_by(|a, b| b.cmp(a));
        // `ALL_DUE_BILLS`, payoffs, and post-maturity payments allocate vertically across bills.
        let part_by_part = was_paid_off
            || loan.waterfall_scope == Some(WaterfallScope::AllDueBills)
            || (traces[ti].effective_date > last_due && loan.billing_model != BillingModel::Amortized);
        if part_by_part {
            for part in parts_back(ti) {
                for &bi in &bills_back {
                    steps.push(RefundStep::Bill(ti, bi, part));
                    if part == PaymentPart::Principal {
                        steps.push(RefundStep::AddedInterest(ti, bi));
                    }
                }
            }
        } else {
            for &bi in &bills_back {
                steps.extend(
                    parts_back(ti)
                        .into_iter()
                        .map(|part| RefundStep::Bill(ti, bi, part)),
                );
                steps.push(RefundStep::AddedInterest(ti, bi));
            }
        }
        // Reverse this payment's own unbilled added interest / dated fees (+ bill-gap credits)
        // before touching earlier payments' bills (#167).
        steps.push(RefundStep::OutsideBills(ti));
    }
    steps
}

/// `AMORTIZED` (#163): cancel refunded extra principal LIFO from `paid_ahead` (which never lowered
/// schedule interest yet), and only push any remainder already absorbed by a rebuild into `refund_moves`.
pub(super) fn move_refunded_principal(
    ref_date: Ymd,
    on_top: i64,
    paid_ahead: &mut Vec<(Ymd, i64)>,
    refund_moves: &mut Vec<(Ymd, i64)>,
) -> i64 {
    let mut rem = on_top.max(0);
    while rem > 0 {
        let Some(last) = paid_ahead.last_mut() else {
            break;
        };
        let avail = last.1.saturating_neg().max(0);
        if avail == 0 {
            paid_ahead.pop();
            continue;
        }
        let take = rem.min(avail);
        last.1 += take;
        rem -= take;
        if last.1 == 0 {
            paid_ahead.pop();
        }
    }
    if rem > 0 {
        refund_moves.push((ref_date, rem));
    }
    rem
}

/// What every bill still asks when late days are counted. `AMORTIZED` with `ALL_DUE_BILLS` counts
/// the cash applied toward due bills in due order (Loan B3, #180, #181), excluding fees that do not
/// count toward delinquency.
pub(super) fn open_for_late_days(
    loan: &ServicingLoanInput,
    bills: &[ServicingBill],
    bill_dates: &[(Ymd, Ymd)],
    as_of: Ymd,
) -> Vec<i64> {
    let base: Vec<i64> = if loan.billing_model != BillingModel::Amortized
        || loan.waterfall_scope != Some(WaterfallScope::AllDueBills)
    {
        bills.iter().map(|b| b.remaining_due_cents).collect()
    } else {
        let is_due = |bi: usize| bill_dates.get(bi).is_some_and(|&(_, d)| d <= as_of);
        let mut cash = (0..bills.len())
            .filter(|&bi| is_due(bi))
            .map(|bi| {
                bills[bi]
                    .total_due_cents
                    .saturating_sub(bills[bi].remaining_due_cents)
                    .max(0)
            })
            .fold(0i64, i64::saturating_add);
        bills
            .iter()
            .enumerate()
            .map(|(bi, b)| {
                if !is_due(bi) {
                    return b.remaining_due_cents;
                }
                let covered = cash.min(b.total_due_cents);
                cash -= covered;
                b.total_due_cents - covered
            })
            .collect()
    };
    if let Some(pct_bps) = loan.delinquency_threshold_pct_bps {
        let pct_rem = super::helpers::pct_rule_status_remaining(
            bills,
            pct_bps,
            loan.opening.as_ref(),
            0,
            None,
        );
        base.into_iter()
            .zip(pct_rem)
            .map(|(r, p)| r.min(p))
            .collect()
    } else {
        base
    }
}

/// Apply a forward-dated cash refund (`mode == CASH_REFUND` or `isAdhocRefund == true`, #147, #163):
/// 1. Held unallocated overpayment first (target payment, then other payments newest-first).
/// 2. Target payment's own principal on top of bills.
/// 3. Money on bills not yet due (last bill first, target payment then others, skipped on payoffs),
///    then other payments' `convertExcessToPrincipal` (newest-first, excluding `applyTo: ["PRINCIPAL"]`).
/// 4. Payment's own bills backwards in reverse payment order (vertical for `ALL_DUE_BILLS` / payoff /
///    post-maturity), then other payments' bills newest-first.
/// 5. Unbilled allocations (residual principal, unbilled interest, dated fees) — reversing any matching
///    bill-gap credits (#48/#66/#167) so no ghost credits remain on bills.
/// 6. Any remainder beyond recorded traces (e.g. post-handoff) restores principal.
#[allow(clippy::too_many_arguments)]
pub(super) fn apply_cash_refund_event(
    loan: &ServicingLoanInput,
    ref_date: Ymd,
    refund: &ServicingRefund,
    linked_dep_id: Option<&str>,
    adhoc_dep: Option<&ServicingDeposit>,
    was_paid_off: bool,
    prin_before: i64,
    total_refunded_cents: &mut i64,
    total_overpayment_cents: &mut i64,
    traces: &mut Vec<DepositAllocationTrace>,
    bills: &mut [ServicingBill],
    bill_dates: &[(Ymd, Ymd)],
    bill_reopen_due_floor: &mut Vec<Option<Ymd>>,
    dated_fees: &mut [DatedFeeState],
    bill_gap_credits: &mut Vec<BillGapCreditRecord>,
) -> Result<CashRefundOutcome, String> {
    if bill_reopen_due_floor.len() < bills.len() {
        bill_reopen_due_floor.resize(bills.len(), None);
    }
    let amt = refund.amount_cents.max(0);
    if amt == 0 {
        return Ok(CashRefundOutcome::default());
    }
    *total_refunded_cents = checked_add_i64(*total_refunded_cents, amt, "totalRefundedCents")?;
    let mut rem = amt;
    let mut out = CashRefundOutcome::default();

    let target_indices: Vec<usize> = if let Some(lid) = linked_dep_id {
        traces
            .iter()
            .enumerate()
            .filter(|(_, t)| t.deposit_id == lid && t.applied_as_of_snapshot)
            .map(|(i, _)| i)
            .collect()
    } else {
        (0..traces.len())
            .rev()
            .filter(|&i| traces[i].active && traces[i].applied_as_of_snapshot)
            .collect()
    };

    // 1. Held unallocated overpayment goes back first: target payment(s), then other applied payments (#153 Part A).
    let own_first: Vec<usize> = target_indices
        .iter()
        .copied()
        .chain((0..traces.len()).rev().filter(|i| !target_indices.contains(i)))
        .collect();
    for ti in own_first {
        let t = &mut traces[ti];
        if rem <= 0 || !t.active || !t.applied_as_of_snapshot {
            continue;
        }
        let held = rem
            .min(t.unallocated_excess_cents.max(0))
            .min((*total_overpayment_cents).max(0));
        if held > 0 {
            t.unallocated_excess_cents -= held;
            t.refunded_cents = checked_add_i64(t.refunded_cents, held, "traceRefunded")?;
            if !t
                .refunds
                .iter()
                .any(|r| r.id == refund.id && r.effective_date == refund.effective_date)
            {
                t.refunds.push(refund.clone());
            }
            *total_overpayment_cents -= held;
            rem -= held;
        }
    }

    // Stages 2-5: reverse applied money in last-thing-done order (#163).
    let others: Vec<usize> = (0..traces.len())
        .rev()
        .filter(|&i| !target_indices.contains(&i) && traces[i].active && traces[i].applied_as_of_snapshot)
        .collect();
    let steps = refund_steps(
        loan,
        ref_date,
        was_paid_off,
        &target_indices,
        &others,
        traces,
        bills,
        bill_dates,
        bill_gap_credits,
    );
    let open_before = open_for_late_days(loan, bills, bill_dates, ref_date);
    let mut reopened_bills: std::collections::BTreeSet<usize> = std::collections::BTreeSet::new();
    let target_eff_dates: std::collections::HashSet<String> = target_indices
        .iter()
        .map(|&ti| traces[ti].effective_date.clone())
        .collect();
    for step in steps {
        if rem <= 0 {
            break;
        }
        let (RefundStep::OnTopOfBills(ti)
        | RefundStep::ExcessToPrincipal(ti)
        | RefundStep::Bill(ti, _, _)
        | RefundStep::AddedInterest(ti, _)
        | RefundStep::OutsideBills(ti)) = step;
        let t = &mut traces[ti];
        let left = rem.min(t.gross_amount_cents.saturating_sub(t.refunded_cents).max(0));
        if left <= 0 {
            continue;
        }
        let (mut p, mut i, mut fees) = (0i64, 0i64, 0i64);
        match step {
            RefundStep::OnTopOfBills(_) | RefundStep::ExcessToPrincipal(_) => {
                let on_bills: i64 = t
                    .bill_allocations
                    .iter()
                    .map(|a| a.allocated_principal_cents.max(0))
                    .fold(0i64, i64::saturating_add);
                let from_excess = t.excess_to_principal_cents.max(0);
                p = left.min(t.allocated_principal_cents.saturating_sub(on_bills).max(0));
                if matches!(step, RefundStep::ExcessToPrincipal(_)) {
                    p = p.min(from_excess);
                }
                t.excess_to_principal_cents -= p.min(from_excess);
                out.rev_prin_on_top =
                    checked_add_i64(out.rev_prin_on_top, p, "refundRevPrinOnTop")?;
            }
            RefundStep::Bill(_, bi, part) => {
                let b = &mut bills[bi];
                let Some(a) = t.bill_allocations.iter_mut().find(|a| a.bill_no == b.bill_no) else {
                    continue;
                };
                // Cash above what the bill asks for (e.g. a fee paid last) can reverse without opening the bill.
                let spare = b
                    .total_paid_cents
                    .saturating_add(b.remaining_due_cents)
                    .saturating_sub(b.total_due_cents)
                    .max(0);
                let cut = match part {
                    PaymentPart::Principal => {
                        let p_lim = left
                            .min(a.allocated_principal_cents.max(0))
                            .min(b.paid_principal_cents.max(0));
                        let p_tr = p_lim.min(t.allocated_principal_cents.max(0));
                        let io_spill_i = (p_lim - p_tr).min(t.allocated_interest_cents.max(0));
                        p = p_tr;
                        i = io_spill_i;
                        let total_cut = p_tr + io_spill_i;
                        a.allocated_principal_cents -= total_cut;
                        b.paid_principal_cents -= total_cut;
                        out.rev_io_reclass_int =
                            checked_add_i64(out.rev_io_reclass_int, io_spill_i, "refundRevIoReclassInt")?;
                        total_cut
                    }
                    PaymentPart::Interest => {
                        let i_lim = left
                            .min(a.allocated_interest_cents.max(0))
                            .min(b.paid_interest_cents.max(0));
                        let i_tr = i_lim.min(t.allocated_interest_cents.max(0));
                        let io_spill_p = (i_lim - i_tr).min(t.allocated_principal_cents.max(0));
                        i = i_tr;
                        p = io_spill_p;
                        let total_cut = i_tr + io_spill_p;
                        a.allocated_interest_cents -= total_cut;
                        b.paid_interest_cents -= total_cut;
                        out.rev_cash_bill_int =
                            checked_add_i64(out.rev_cash_bill_int, i_tr, "refundRevCashBillInt")?;
                        total_cut
                    }
                    PaymentPart::Fees => {
                        fees = left
                            .min(a.allocated_fees_cents.max(0))
                            .min(t.allocated_fees_cents.max(0))
                            .min(b.paid_fees_cents.max(0));
                        a.allocated_fees_cents -= fees;
                        b.paid_fees_cents -= fees;
                        fees
                    }
                };
                if cut == 0 {
                    continue;
                }
                let mut in_lines = cut;
                for s in b.payments.iter_mut().rev().filter(|s| s.deposit_id == t.deposit_id) {
                    let paid = match part {
                        PaymentPart::Principal => &mut s.allocated_principal_cents,
                        PaymentPart::Interest => &mut s.allocated_interest_cents,
                        PaymentPart::Fees => &mut s.allocated_fees_cents,
                    };
                    let c = in_lines.min((*paid).max(0));
                    *paid -= c;
                    s.total_cents = (s.total_cents - c).max(0);
                    in_lines -= c;
                }
                b.payments.retain(|s| s.total_cents > 0);
                b.split_payment = b.payments.len() > 1;
                b.total_paid_cents = (b.total_paid_cents - cut).max(0);
                a.total_cents = (a.total_cents - cut).max(0);
                if !was_paid_off && cut > spare {
                    b.remaining_due_cents = (b.remaining_due_cents + cut - spare).min(b.total_due_cents);
                    reopened_bills.insert(bi);
                }
                a.bill_remaining_after_cents = b.remaining_due_cents;
            }
            RefundStep::AddedInterest(_, _) | RefundStep::OutsideBills(_) => {
                let only_bill = match step {
                    RefundStep::AddedInterest(_, bi_idx) => Some(bills[bi_idx].bill_no),
                    _ => None,
                };
                if only_bill.is_some() {
                    i = bill_gap_credits
                        .iter()
                        .filter(|r| {
                            r.deposit_id == t.deposit_id && !r.is_fee && Some(r.bill_no) == only_bill
                        })
                        .map(|r| r.ci.saturating_add(r.cp).saturating_add(r.cf).max(0))
                        .fold(0i64, i64::saturating_add)
                        .min(left)
                        .min(t.allocated_interest_cents.max(0));
                } else {
                    p = left.min(t.allocated_principal_cents.max(0));
                    i = (left - p).min(t.allocated_interest_cents.max(0));
                    fees = (left - p - i).min(t.allocated_fees_cents.max(0));
                }
                out.rev_prin_on_top =
                    checked_add_i64(out.rev_prin_on_top, p, "refundRevPrinOnTop")?;
                let mut f_left = fees;
                for df in dated_fees
                    .iter_mut()
                    .rev()
                    .filter(|df| df.paid_by.contains(&t.deposit_id))
                {
                    let cut = f_left.min(df.paid_cents.max(0));
                    df.paid_cents -= cut;
                    f_left -= cut;
                }
                // Undo any matching bill-gap credits (#48/#66/#167/#182) so refunded fees or added interest
                // leave no ghost credits on bills.
                for (want_fee, mut g_left) in [(false, i), (true, fees)] {
                    if g_left <= 0 {
                        continue;
                    }
                    for rec in bill_gap_credits
                        .iter_mut()
                        .rev()
                        .filter(|r| r.deposit_id == t.deposit_id && r.is_fee == want_fee)
                        .filter(|r| only_bill.is_none() || Some(r.bill_no) == only_bill)
                    {
                        if g_left <= 0 {
                            break;
                        }
                        let rec_tot = rec.ci.saturating_add(rec.cp).saturating_add(rec.cf).max(0);
                        let undo = g_left.min(rec_tot);
                        if undo <= 0 {
                            continue;
                        }
                        let cut_cf = undo.min(rec.cf.max(0));
                        let cut_cp = (undo - cut_cf).min(rec.cp.max(0));
                        let cut_ci = (undo - cut_cf - cut_cp).min(rec.ci.max(0));
                        rec.cf -= cut_cf;
                        rec.cp -= cut_cp;
                        rec.ci -= cut_ci;
                        g_left -= undo;
                        if let Some(bi_idx) = bills.iter().position(|b| b.bill_no == rec.bill_no) {
                            let b = &mut bills[bi_idx];
                            b.paid_interest_cents = (b.paid_interest_cents - cut_ci).max(0);
                            b.paid_principal_cents = (b.paid_principal_cents - cut_cp).max(0);
                            b.paid_fees_cents = (b.paid_fees_cents - cut_cf).max(0);
                            b.total_paid_cents = (b.total_paid_cents - undo).max(0);
                            if want_fee {
                                b.late_fee_credit_cents = (b.late_fee_credit_cents - undo).max(0);
                            }
                            if !was_paid_off {
                                b.remaining_due_cents =
                                    (b.remaining_due_cents + undo).min(b.total_due_cents);
                                if undo > 0 {
                                    reopened_bills.insert(bi_idx);
                                }
                            }
                            out.rev_gap_pushed_int = checked_add_i64(
                                out.rev_gap_pushed_int,
                                cut_ci,
                                "refundRevGapPushedInt",
                            )?;
                        }
                    }
                }
                bill_gap_credits.retain(|r| r.ci.saturating_add(r.cp).saturating_add(r.cf) > 0);
            }
        }
        let cut = checked_add_i64(checked_add_i64(p, i, "refundCut")?, fees, "refundCut")?;
        if cut == 0 {
            continue;
        }
        t.allocated_principal_cents -= p;
        t.allocated_interest_cents -= i;
        t.allocated_fees_cents -= fees;
        t.net_applied_cents = (t.net_applied_cents - cut).max(0);
        t.bill_allocations.retain(|a| a.total_cents > 0);
        t.refunded_cents = checked_add_i64(t.refunded_cents, cut, "traceRefunded")?;
        if !t
            .refunds
            .iter()
            .any(|r| r.id == refund.id && r.effective_date == refund.effective_date)
        {
            t.refunds.push(refund.clone());
        }
        rem -= cut;
        out.rev_prin = checked_add_i64(out.rev_prin, p, "refundRevPrin")?;
        out.rev_int = checked_add_i64(out.rev_int, i, "refundRevInt")?;
    }
    // #381 Point 11: When a refund reopens an earlier bill while a same-day surviving fee/added-interest
    // gap credit sits stranded on a later bill (because `unwind_same_day_fee_gaps` pushed it forward),
    // shift that gap credit back onto the reopened earlier bill.
    if !was_paid_off && !reopened_bills.is_empty() && !bill_gap_credits.is_empty() {
        let dep_eff_date: std::collections::HashMap<String, String> = traces
            .iter()
            .map(|t| (t.deposit_id.clone(), t.effective_date.clone()))
            .collect();
        let mut new_records: Vec<BillGapCreditRecord> = Vec::new();
        for rec in bill_gap_credits.iter_mut() {
            let same_day = dep_eff_date
                .get(&rec.deposit_id)
                .is_some_and(|ed| target_eff_dates.contains(ed));
            if !same_day {
                continue;
            }
            let Some(bi_later) = bills.iter().position(|b| b.bill_no == rec.bill_no) else {
                continue;
            };
            loop {
                let rec_tot = rec.ci.saturating_add(rec.cp).saturating_add(rec.cf).max(0);
                if rec_tot <= 0 {
                    break;
                }
                let Some(&bi_early) = reopened_bills
                    .iter()
                    .find(|&&be| be < bi_later && bills[be].remaining_due_cents > 0)
                else {
                    break;
                };
                let mv = rec_tot.min(bills[bi_early].remaining_due_cents);
                if mv <= 0 {
                    break;
                }
                let cut_cf = mv.min(rec.cf.max(0));
                let cut_cp = (mv - cut_cf).min(rec.cp.max(0));
                let cut_ci = (mv - cut_cf - cut_cp).min(rec.ci.max(0));
                rec.cf -= cut_cf;
                rec.cp -= cut_cp;
                rec.ci -= cut_ci;
                {
                    let bl = &mut bills[bi_later];
                    bl.paid_interest_cents = (bl.paid_interest_cents - cut_ci).max(0);
                    bl.paid_principal_cents = (bl.paid_principal_cents - cut_cp).max(0);
                    bl.paid_fees_cents = (bl.paid_fees_cents - cut_cf).max(0);
                    bl.total_paid_cents = (bl.total_paid_cents - mv).max(0);
                    if rec.is_fee {
                        bl.late_fee_credit_cents = (bl.late_fee_credit_cents - mv).max(0);
                    }
                    bl.remaining_due_cents = (bl.remaining_due_cents + mv).min(bl.total_due_cents);
                }
                let (add_ci, add_cp, add_cf, early_bill_no) = {
                    let be = &mut bills[bi_early];
                    let i_rem = (be.scheduled_interest_cents - be.paid_interest_cents).max(0);
                    let p_rem = (be.scheduled_principal_cents - be.paid_principal_cents).max(0);
                    let (aci, acp, acf) = if rec.is_fee {
                        let acp = mv.min(p_rem);
                        let aci = (mv - acp).min(i_rem);
                        let acf = mv - acp - aci;
                        be.late_fee_credit_cents =
                            checked_add_i64(be.late_fee_credit_cents, mv, "lateFeeCreditCents")?;
                        (aci, acp, acf)
                    } else {
                        let aci = mv.min(i_rem);
                        let acp = (mv - aci).min(p_rem);
                        let acf = mv - aci - acp;
                        (aci, acp, acf)
                    };
                    be.paid_interest_cents =
                        checked_add_i64(be.paid_interest_cents, aci, "paidInterestCents")?;
                    be.paid_principal_cents =
                        checked_add_i64(be.paid_principal_cents, acp, "paidPrincipalCents")?;
                    be.paid_fees_cents =
                        checked_add_i64(be.paid_fees_cents, acf, "paidFeesCents")?;
                    be.total_paid_cents =
                        checked_add_i64(be.total_paid_cents, mv, "billTotalPaidCents")?;
                    be.remaining_due_cents = (be.remaining_due_cents - mv).max(0);
                    (aci, acp, acf, be.bill_no)
                };
                new_records.push(BillGapCreditRecord {
                    deposit_id: rec.deposit_id.clone(),
                    bill_no: early_bill_no,
                    is_fee: rec.is_fee,
                    ci: add_ci,
                    cp: add_cp,
                    cf: add_cf,
                });
                out.rev_gap_pushed_int = checked_add_i64(
                    out.rev_gap_pushed_int,
                    cut_ci - add_ci,
                    "refundShiftGapPushedInt",
                )?;
            }
        }
        bill_gap_credits.extend(new_records);
        bill_gap_credits.retain(|r| r.ci.saturating_add(r.cp).saturating_add(r.cf) > 0);
    }
    // #180: Only a bill that was not late before the whole refund starts again from the refund day.
    // A bill that was already past due (exceeding `delinquency_threshold_cents`) keeps its due date.
    if !was_paid_off {
        let open_after = open_for_late_days(loan, bills, bill_dates, ref_date);
        for (bi, (before, after)) in open_before.iter().zip(&open_after).enumerate() {
            let bill_due = bills.get(bi).map_or(0, |b| b.total_due_cents);
            let limit = super::helpers::bill_delinquency_limit_cents(
                loan.delinquency_threshold_cents,
                loan.delinquency_threshold_pct_bps,
                bill_due,
            );
            if *before <= limit && *after > limit && bill_dates.get(bi).is_some_and(|&(_, d)| d < ref_date) {
                bill_reopen_due_floor[bi] =
                    Some(bill_reopen_due_floor[bi].map_or(ref_date, |e| e.max(ref_date)));
            }
        }
    }
    if rem > 0 {
        // Refund exceeding recorded prior traces (e.g. post-handoff loan):
        // deduct remaining overpayment if any, else restore directly to principal.
        let from_ov = rem.min((*total_overpayment_cents).max(0));
        *total_overpayment_cents -= from_ov;
        rem -= from_ov;
        if rem > 0 {
            out.rev_prin = checked_add_i64(out.rev_prin, rem, "adhocRefundPrin")?;
            out.rev_prin_on_top = checked_add_i64(out.rev_prin_on_top, rem, "adhocRefundPrinOnTop")?;
        }
    }
    if let Some(dep) = adhoc_dep {
        traces.push(DepositAllocationTrace {
            deposit_id: dep.id.clone(),
            effective_date: ref_date.to_iso(),
            channel: dep.channel.clone(),
            note: dep.note.clone(),
            gross_amount_cents: dep.amount_cents,
            refunded_cents: amt,
            net_applied_cents: 0,
            excess_to_principal_cents: 0,
            unallocated_excess_cents: 0,
            allocated_fees_cents: 0,
            allocated_interest_cents: 0,
            allocated_principal_cents: 0,
            loan_principal_before_cents: prin_before,
            loan_principal_after_cents: checked_add_i64(prin_before, out.rev_prin, "adhocPrinAfter")?,
            bills_touched: Vec::new(),
            bill_allocations: Vec::new(),
            refunds: vec![refund.clone()],
            active: true,
            applied_as_of_snapshot: true,
            held_until_due_date: None,
        });
    }
    Ok(out)
}

/// #319 Point 1: After a partial refund on an `AMORTIZED` loan leaves cash on an unopened/future
/// bill (`due > ref_date`, `total_paid_cents > 0`, `remaining_due_cents > 0`), re-split that
/// bill's remaining interest+principal cash in the loan's configured waterfall order so the
/// bill matches what a handoff (`setup.rs` `paidAheadCents`) re-allocates. Returns the net change
/// in `paid_principal_cents` (negative when cash moved from principal back to interest).
pub(super) fn resplit_amortized_future_bills_after_refund(
    loan: &ServicingLoanInput,
    ref_date: Ymd,
    bills: &mut [ServicingBill],
    bill_dates: &[(Ymd, Ymd)],
    traces: &mut [DepositAllocationTrace],
) -> Result<i64, String> {
    let wf: Vec<&str> = if loan.allocation_strategy == AllocationStrategy::CustomOrder
        && !loan.custom_waterfall.is_empty()
    {
        loan.custom_waterfall.iter().map(String::as_str).collect()
    } else {
        vec!["FEES", "INTEREST", "PRINCIPAL"]
    };
    let prin_before_int = wf
        .iter()
        .position(|&s| s == "PRINCIPAL")
        .is_some_and(|pp| wf.iter().position(|&s| s == "INTEREST").is_none_or(|ip| pp < ip));
    let mut net_prin_delta = 0i64;
    for (bi, b) in bills.iter_mut().enumerate() {
        let Some(&(_, due)) = bill_dates.get(bi) else {
            continue;
        };
        if due <= ref_date || b.total_paid_cents <= 0 || b.remaining_due_cents <= 0 {
            continue;
        }
        let cash = b.paid_interest_cents.saturating_add(b.paid_principal_cents);
        if cash <= 0 {
            continue;
        }
        let old_p = b.paid_principal_cents;
        let (target_i, target_p) = if prin_before_int {
            let tp = cash.min(b.scheduled_principal_cents.max(0));
            let ti = (cash - tp).min(b.scheduled_interest_cents.max(0));
            (ti, tp)
        } else {
            let ti = cash.min(b.scheduled_interest_cents.max(0));
            let tp = (cash - ti).min(b.scheduled_principal_cents.max(0));
            (ti, tp)
        };
        if target_i == b.paid_interest_cents && target_p == old_p {
            continue;
        }
        if target_i.saturating_add(target_p) != cash {
            continue;
        }
        // Only re-split when every cent of interest+principal on the bill is accounted for by
        // its payment slices (so unnamed opening credits are never distorted).
        let slice_ip: i64 = b
            .payments
            .iter()
            .map(|s| s.allocated_interest_cents.saturating_add(s.allocated_principal_cents))
            .fold(0i64, i64::saturating_add);
        if slice_ip != cash {
            continue;
        }
        let mut i_left = target_i;
        let mut p_left = target_p;
        for s in b.payments.iter_mut() {
            let s_cash = s.allocated_interest_cents.saturating_add(s.allocated_principal_cents);
            let old_si = s.allocated_interest_cents;
            let old_sp = s.allocated_principal_cents;
            let (new_si, new_sp) = if prin_before_int {
                let np = s_cash.min(p_left);
                (s_cash - np, np)
            } else {
                let ni = s_cash.min(i_left);
                (ni, s_cash - ni)
            };
            i_left -= new_si;
            p_left -= new_sp;
            if new_si == old_si && new_sp == old_sp {
                continue;
            }
            let di = new_si - old_si;
            let dp = new_sp - old_sp;
            s.allocated_interest_cents = new_si;
            s.allocated_principal_cents = new_sp;
            if let Some(t) = traces.iter_mut().find(|t| t.deposit_id == s.deposit_id) {
                t.allocated_interest_cents = checked_add_i64(
                    t.allocated_interest_cents,
                    di,
                    "resplitTraceInt",
                )?;
                t.allocated_principal_cents = checked_add_i64(
                    t.allocated_principal_cents,
                    dp,
                    "resplitTracePrin",
                )?;
                t.loan_principal_after_cents = checked_sub_i64(
                    t.loan_principal_after_cents,
                    dp,
                    "resplitTracePrinAfter",
                )?
                .max(0);
                if let Some(a) = t.bill_allocations.iter_mut().find(|a| a.bill_no == b.bill_no) {
                    a.allocated_interest_cents = checked_add_i64(
                        a.allocated_interest_cents,
                        di,
                        "resplitAllocInt",
                    )?;
                    a.allocated_principal_cents = checked_add_i64(
                        a.allocated_principal_cents,
                        dp,
                        "resplitAllocPrin",
                    )?;
                }
            }
        }
        b.paid_interest_cents = target_i;
        b.paid_principal_cents = target_p;
        net_prin_delta = checked_add_i64(net_prin_delta, target_p - old_p, "resplitNetPrinDelta")?;
    }
    Ok(net_prin_delta)
}

/// #351: When refunding a prior receipt after a closing payoff credit (`creditUnusedDaysOnPayoff`
/// or `#150` negative interest credit) leaves net `allocated_interest_cents` negative across all
/// applied traces, shift the negative interest against that closing trace's principal repayment
/// (and matching bill allocations/slices) and reclassify the same amount of the refund from
/// `rev_int` to `rev_prin` so total paid interest never goes negative.
pub(super) fn reconcile_refund_against_interest_credit_traces(
    traces: &mut [DepositAllocationTrace],
    bills: &mut [ServicingBill],
    rev_prin: &mut i64,
    rev_int: &mut i64,
) -> Result<(), String> {
    if *rev_int <= 0 {
        return Ok(());
    }
    let mut net_paid_int: i64 = traces
        .iter()
        .filter(|t| t.active && t.applied_as_of_snapshot)
        .map(|t| t.allocated_interest_cents)
        .fold(0i64, i64::saturating_add);
    while net_paid_int < 0 && *rev_int > 0 {
        let Some(ci) = traces.iter().rposition(|t| {
            t.active
                && t.applied_as_of_snapshot
                && t.allocated_interest_cents < 0
                && t.allocated_principal_cents > 0
        }) else {
            break;
        };
        let shift = (-net_paid_int)
            .min(*rev_int)
            .min(-traces[ci].allocated_interest_cents)
            .min(traces[ci].allocated_principal_cents);
        if shift <= 0 {
            break;
        }
        traces[ci].allocated_interest_cents = checked_add_i64(
            traces[ci].allocated_interest_cents,
            shift,
            "refundCreditShiftInt",
        )?;
        traces[ci].allocated_principal_cents = checked_sub_i64(
            traces[ci].allocated_principal_cents,
            shift,
            "refundCreditShiftPrin",
        )?;
        let dep_id = traces[ci].deposit_id.clone();
        let mut left_bill = shift;
        for alloc in traces[ci].bill_allocations.iter_mut() {
            if left_bill <= 0 {
                break;
            }
            let take = left_bill.min(alloc.allocated_principal_cents.max(0));
            if take <= 0 {
                continue;
            }
            alloc.allocated_principal_cents -= take;
            alloc.allocated_interest_cents = checked_add_i64(
                alloc.allocated_interest_cents,
                take,
                "refundCreditShiftAllocInt",
            )?;
            if let Some(b) = bills.iter_mut().find(|b| b.bill_no == alloc.bill_no) {
                let b_take = take.min(b.paid_principal_cents.max(0));
                b.paid_principal_cents -= b_take;
                b.paid_interest_cents = checked_add_i64(
                    b.paid_interest_cents,
                    b_take,
                    "refundCreditShiftBillInt",
                )?;
                let mut sl_left = b_take;
                for sl in b.payments.iter_mut().filter(|s| s.deposit_id == dep_id) {
                    if sl_left <= 0 {
                        break;
                    }
                    let st = sl_left.min(sl.allocated_principal_cents.max(0));
                    sl.allocated_principal_cents -= st;
                    sl.allocated_interest_cents = checked_add_i64(
                        sl.allocated_interest_cents,
                        st,
                        "refundCreditShiftSliceInt",
                    )?;
                    sl_left -= st;
                }
            }
            left_bill -= take;
        }
        *rev_int -= shift;
        *rev_prin = checked_add_i64(*rev_prin, shift, "refundCreditShiftRevPrin")?;
        net_paid_int = net_paid_int.saturating_add(shift);
    }
    Ok(())
}

/// #185: A new agreement (`MODIFY`, `FREQUENCY`) replaces every bill due after it starts.
/// What a payment had already put on those bills stays paid: the payment no longer names the
/// replaced bill and shows that money as extra. Fees of a replaced bill go to principal.
/// With `open_interest` (`AMORTIZED`), its interest pays open interest first, then principal.
/// Any excess replaced fees or interest above open interest + principal is returned to
/// `unallocated_excess_cents` and `*total_overpayment_cents` (#346).
/// Stale bill-gap credit records on replaced bills are pruned so reused `bill_no` values are
/// never corrupted by a later refund. Returns `(to_interest, to_principal, unnamed_to_prin)`.
#[allow(clippy::too_many_arguments)]
pub(super) fn release_payments_on_replaced_bills(
    agreed: Ymd,
    principal: i64,
    open_interest: Option<i64>,
    opening_prepaid_periods: Option<&mut Vec<(Ymd, Ymd, i64, i64)>>,
    bills: &[ServicingBill],
    bill_dates: &[(Ymd, Ymd)],
    traces: &mut [DepositAllocationTrace],
    bill_gap_credits: &mut Vec<BillGapCreditRecord>,
    total_overpayment_cents: &mut i64,
) -> Result<(i64, i64, i64), String> {
    let mut extra_prepaid_int = 0i64;
    if let Some(pp_list) = opening_prepaid_periods {
        let mut kept = Vec::with_capacity(pp_list.len());
        for entry in pp_list.drain(..) {
            if entry.1 > agreed {
                extra_prepaid_int = checked_add_i64(
                    extra_prepaid_int,
                    entry.3.max(0),
                    "releaseOpeningPrepaidInt",
                )?;
            } else {
                kept.push(entry);
            }
        }
        *pp_list = kept;
    }
    let replaced: Vec<u32> = bills
        .iter()
        .zip(bill_dates)
        .filter(|(b, &(_, due))| due > agreed && b.total_paid_cents > 0)
        .map(|(b, _)| b.bill_no)
        .collect();
    if replaced.is_empty() && extra_prepaid_int == 0 {
        return Ok((0, 0, 0));
    }
    let (mut to_interest, mut to_principal, mut unnamed_to_prin) = (0i64, 0i64, 0i64);
    if let Some(open) = open_interest {
        // A bill can have more interest/fees paid than its payments name: added interest (#167) or opening.paidAheadCents (#196) took the money.
        let on_bills_fees: i64 = bills
            .iter()
            .filter(|b| replaced.contains(&b.bill_no))
            .map(|b| b.paid_fees_cents)
            .fold(0i64, i64::saturating_add);
        let named_fees: i64 = traces
            .iter()
            .flat_map(|t| &t.bill_allocations)
            .filter(|a| replaced.contains(&a.bill_no))
            .map(|a| a.allocated_fees_cents)
            .fold(0i64, i64::saturating_add);
        let unnamed_fees = (on_bills_fees - named_fees).max(0);
        let on_bills: i64 = bills
            .iter()
            .filter(|b| replaced.contains(&b.bill_no))
            .map(|b| b.paid_interest_cents)
            .fold(0i64, i64::saturating_add);
        let named: i64 = traces
            .iter()
            .flat_map(|t| &t.bill_allocations)
            .filter(|a| replaced.contains(&a.bill_no))
            .map(|a| a.allocated_interest_cents)
            .fold(0i64, i64::saturating_add);
        let unnamed_int = checked_add_i64(
            (on_bills - named).max(0),
            extra_prepaid_int,
            "releaseUnnamedInt",
        )?;
        to_interest = unnamed_int.min(open.max(0));
        let unnamed_extra = checked_add_i64(unnamed_fees, unnamed_int - to_interest, "releaseUnnamedExtra")?;
        unnamed_to_prin = unnamed_extra.min(principal.max(0));
        to_principal = checked_add_i64(to_principal, unnamed_to_prin, "releaseUnnamedToPrin")?;
        let unnamed_excess = (unnamed_extra - unnamed_to_prin).max(0);
        if unnamed_excess > 0 {
            *total_overpayment_cents =
                checked_add_i64(*total_overpayment_cents, unnamed_excess, "releaseUnnamedExcess")?;
        }
    }
    bill_gap_credits.retain(|r| !replaced.contains(&r.bill_no));
    for t in traces.iter_mut() {
        let (mut fees, mut int, mut prin) = (0i64, 0i64, 0i64);
        t.bill_allocations.retain(|a| {
            let gone = replaced.contains(&a.bill_no);
            if gone {
                fees = fees.saturating_add(a.allocated_fees_cents.max(0));
                int = int.saturating_add(a.allocated_interest_cents.max(0));
                prin = prin.saturating_add(a.allocated_principal_cents.max(0));
            }
            !gone
        });
        t.bills_touched.retain(|no| !replaced.contains(no));
        let room = (principal - to_principal).max(0);
        let fees_avail = fees.min(t.allocated_fees_cents.max(0));
        let fees_moved = fees_avail.min(room);
        let mut excess_fees = fees_avail - fees_moved;
        let mut excess_int = 0i64;
        let int_moved = match open_interest {
            Some(open) => {
                let pays_open = int.min((open - to_interest).max(0));
                to_interest = to_interest.saturating_add(pays_open);
                let int_avail = (int - pays_open).min(t.allocated_interest_cents.max(0));
                let mv = int_avail.min(room - fees_moved);
                excess_int = int_avail - mv;
                mv
            }
            None => 0,
        };
        let extra = if open_interest.is_some() {
            prin
        } else {
            // In DSI/MOB a bill line's split is not the payment's own: extra is the principal this money really paid.
            int.saturating_add(prin)
                .min((t.allocated_principal_cents - t.excess_to_principal_cents).max(0))
        };
        let moved_to_prin = checked_add_i64(fees_moved, int_moved, "releaseMovedToPrin")?;
        let excess_total = checked_add_i64(excess_fees, excess_int, "releaseExcessTotal")?;
        if excess_fees > t.allocated_fees_cents.max(0) - fees_moved {
            excess_fees = (t.allocated_fees_cents.max(0) - fees_moved).max(0);
        }
        t.allocated_fees_cents -= fees_moved + excess_fees;
        t.allocated_interest_cents -= int_moved + excess_int;
        t.allocated_principal_cents =
            checked_add_i64(t.allocated_principal_cents, moved_to_prin, "releaseAllocPrin")?;
        t.excess_to_principal_cents = checked_add_i64(
            t.excess_to_principal_cents,
            checked_add_i64(extra, moved_to_prin, "releaseExcessPrin")?,
            "releaseExcessPrin",
        )?;
        if excess_total > 0 {
            let returned = checked_add_i64(excess_fees, excess_int, "releaseReturnedExcess")?;
            t.net_applied_cents = (t.net_applied_cents - returned).max(0);
            t.unallocated_excess_cents =
                checked_add_i64(t.unallocated_excess_cents, returned, "releaseTraceExcess")?;
            *total_overpayment_cents =
                checked_add_i64(*total_overpayment_cents, returned, "releaseTotalOverpay")?;
        }
        to_principal = checked_add_i64(to_principal, moved_to_prin, "releaseToPrin")?;
    }
    Ok((to_interest, to_principal, unnamed_to_prin))
}

/// Reconciles already-paid future `AMORTIZED` bills after a principal move (`FORGIVE`, `SET_ASIDE`,
/// `ADD_TO_PRINCIPAL`, or negative balance modification) rebuilds them (#175).
/// Shifts cash between interest and principal on each affected bill, cascades freed excess onto later
/// open bills first, and puts only leftover cash into `unallocated_excess_cents`.
#[allow(clippy::too_many_arguments)]
pub(super) fn reconcile_amort_paid_ahead_after_prin_move(
    ev_date: Ymd,
    paid_before: &[(i64, i64, i64, i64, i64)],
    fees_count_toward_delinquency: bool,
    principal_before_interest: bool,
    bills: &mut [ServicingBill],
    bill_dates: &[(Ymd, Ymd)],
    traces: &mut [DepositAllocationTrace],
    total_overpayment_cents: &mut i64,
) -> Result<(i64, i64), String> {
    let mut net_prin_delta = 0i64;
    let mut unnamed_prin_delta = 0i64;
    let mut excess_pool: Vec<(String, String, usize, i64)> = Vec::new();
    for bi in 0..bills.len() {
        if bill_dates[bi].1 <= ev_date {
            continue;
        }
        let Some(&(old_si, old_sp, old_pi, old_pp, old_pf)) = paid_before.get(bi) else {
            continue;
        };
        if old_si == bills[bi].scheduled_interest_cents && old_sp == bills[bi].scheduled_principal_cents {
            continue;
        }
        let avail_ip = old_pi.saturating_add(old_pp).max(0);
        if avail_ip == 0 {
            continue;
        }
        let si = bills[bi].scheduled_interest_cents.max(0);
        let sp = bills[bi].scheduled_principal_cents.max(0);
        let (new_pi, new_pp, excess) = if avail_ip >= si.saturating_add(sp) {
            (si, sp, avail_ip - si - sp)
        } else {
            let base_pi = old_pi.min(si);
            let base_pp = old_pp.min(sp);
            let freed = (avail_ip - base_pi - base_pp).max(0);
            if principal_before_interest {
                let add_p = freed.min((sp - base_pp).max(0));
                let add_i = (freed - add_p).min((si - base_pi).max(0));
                (base_pi + add_i, base_pp + add_p, 0)
            } else {
                let add_i = freed.min((si - base_pi).max(0));
                let add_p = (freed - add_i).min((sp - base_pp).max(0));
                (base_pi + add_i, base_pp + add_p, 0)
            }
        };
        let dp = new_pp - old_pp;
        let di = new_pi - old_pi;
        if dp == 0 && di == 0 && excess == 0 {
            continue;
        }
        let bill_no = bills[bi].bill_no;
        if dp > 0 && excess == 0 {
            // Interest dropped on a paid-ahead bill (#175): shift `dp` from interest to principal.
            let mut rem_mv = dp;
            for s in bills[bi].payments.iter_mut() {
                if rem_mv <= 0 {
                    break;
                }
                let mv = rem_mv.min(s.allocated_interest_cents.max(0));
                if mv > 0 {
                    s.allocated_interest_cents -= mv;
                    s.allocated_principal_cents += mv;
                    if let Some(t) = traces.iter_mut().find(|t| t.deposit_id == s.deposit_id) {
                        if let Some(a) = t.bill_allocations.iter_mut().find(|a| a.bill_no == bill_no) {
                            a.allocated_interest_cents -= mv;
                            a.allocated_principal_cents += mv;
                        }
                        t.allocated_interest_cents -= mv;
                        t.allocated_principal_cents += mv;
                    }
                    rem_mv -= mv;
                }
            }
            let named_mv = dp - rem_mv;
            if rem_mv > 0 {
                // Unnamed opening.paidAheadCents cash sits on the bill with no BillPaymentSlice (#196).
                let unnamed_avail = bills[bi].paid_interest_cents.saturating_sub(named_mv).max(0);
                let unnamed_mv = rem_mv.min(unnamed_avail);
                rem_mv -= unnamed_mv;
                unnamed_prin_delta = checked_add_i64(
                    unnamed_prin_delta,
                    unnamed_mv,
                    "reconcileUnnamedPaidAheadPrin",
                )?;
            }
            let applied = dp - rem_mv;
            bills[bi].paid_interest_cents -= applied;
            bills[bi].paid_principal_cents += applied;
            net_prin_delta = checked_add_i64(net_prin_delta, applied, "reconcilePaidAheadPrin")?;
        } else if di > 0 && excess == 0 {
            // Interest rose on a paid-ahead bill (e.g., ADD_TO_PRINCIPAL): shift `di` from principal to interest.
            let mut rem_mv = di;
            for s in bills[bi].payments.iter_mut().rev() {
                if rem_mv <= 0 {
                    break;
                }
                let mv = rem_mv.min(s.allocated_principal_cents.max(0));
                if mv > 0 {
                    s.allocated_principal_cents -= mv;
                    s.allocated_interest_cents += mv;
                    if let Some(t) = traces.iter_mut().find(|t| t.deposit_id == s.deposit_id) {
                        if let Some(a) = t.bill_allocations.iter_mut().find(|a| a.bill_no == bill_no) {
                            a.allocated_principal_cents -= mv;
                            a.allocated_interest_cents += mv;
                        }
                        t.allocated_principal_cents -= mv;
                        t.allocated_interest_cents += mv;
                    }
                    rem_mv -= mv;
                }
            }
            let named_mv = di - rem_mv;
            if rem_mv > 0 {
                // Unnamed opening.paidAheadCents cash sits on the bill with no BillPaymentSlice (#196).
                let unnamed_avail = bills[bi].paid_principal_cents.saturating_sub(named_mv).max(0);
                let unnamed_mv = rem_mv.min(unnamed_avail);
                rem_mv -= unnamed_mv;
                unnamed_prin_delta = checked_sub_i64(
                    unnamed_prin_delta,
                    unnamed_mv,
                    "reconcileUnnamedPaidAheadPrin",
                )?;
            }
            let applied = di - rem_mv;
            bills[bi].paid_principal_cents -= applied;
            bills[bi].paid_interest_cents += applied;
            net_prin_delta = checked_sub_i64(net_prin_delta, applied, "reconcilePaidAheadPrin")?;
        } else if excess > 0 {
            // Large forgiveness shrunk bill total below cash paid on it: release excess back onto pool.
            let mut rem_ex = excess;
            for s in bills[bi].payments.iter_mut().rev() {
                if rem_ex <= 0 {
                    break;
                }
                let take_p = rem_ex.min(s.allocated_principal_cents.max(0));
                let take_i = (rem_ex - take_p).min(s.allocated_interest_cents.max(0));
                let take = take_p + take_i;
                if take > 0 {
                    s.allocated_principal_cents -= take_p;
                    s.allocated_interest_cents -= take_i;
                    s.total_cents -= take;
                    if let Some(t) = traces.iter_mut().find(|t| t.deposit_id == s.deposit_id) {
                        if let Some(a) = t.bill_allocations.iter_mut().find(|a| a.bill_no == bill_no) {
                            a.allocated_principal_cents -= take_p;
                            a.allocated_interest_cents -= take_i;
                            a.total_cents -= take;
                        }
                        t.allocated_principal_cents -= take_p;
                        t.allocated_interest_cents -= take_i;
                        t.net_applied_cents -= take;
                    }
                    bills[bi].paid_principal_cents -= take_p;
                    bills[bi].paid_interest_cents -= take_i;
                    bills[bi].total_paid_cents -= take;
                    net_prin_delta = checked_sub_i64(net_prin_delta, take_p, "reconcilePaidAheadExPrin")?;
                    excess_pool.push((s.deposit_id.clone(), s.effective_date.clone(), bi, take));
                    rem_ex -= take;
                }
            }
            if rem_ex > 0 {
                // Also release unnamed opening.paidAheadCents excess sitting on this bill (#196).
                let take_p = rem_ex.min(bills[bi].paid_principal_cents.max(0));
                let take_i = (rem_ex - take_p).min(bills[bi].paid_interest_cents.max(0));
                let take = take_p + take_i;
                if take > 0 {
                    bills[bi].paid_principal_cents -= take_p;
                    bills[bi].paid_interest_cents -= take_i;
                    bills[bi].total_paid_cents -= take;
                    net_prin_delta = checked_sub_i64(net_prin_delta, take_p, "reconcileUnnamedPaidAheadExPrin")?;
                    unnamed_prin_delta = checked_sub_i64(unnamed_prin_delta, take_p, "reconcileUnnamedPaidAheadExPrin")?;
                    excess_pool.push((String::new(), String::new(), bi, take));
                }
            }
            bills[bi].payments.retain(|s| s.total_cents > 0);
            bills[bi].split_payment = bills[bi].payments.len() > 1;
        }
        let paid_for_due = if fees_count_toward_delinquency {
            bills[bi].paid_interest_cents + bills[bi].paid_principal_cents + old_pf
        } else {
            bills[bi].paid_interest_cents + bills[bi].paid_principal_cents
        };
        bills[bi].remaining_due_cents = (bills[bi].total_due_cents - paid_for_due).max(0);
    }
    // First cascade freed excess onto subsequent open future bills (`due > ev_date`).
    for (dep_id, eff_iso, origin_bi, mut amt) in excess_pool {
        if amt <= 0 {
            continue;
        }
        let is_unnamed = dep_id.is_empty();
        for bi in 0..bills.len() {
            if amt <= 0 {
                break;
            }
            if bill_dates[bi].1 <= ev_date || bills[bi].remaining_due_cents <= 0 {
                continue;
            }
            let int_rem = (bills[bi].scheduled_interest_cents - bills[bi].paid_interest_cents).max(0);
            let prin_rem = (bills[bi].scheduled_principal_cents - bills[bi].paid_principal_cents).max(0);
            let add_i = amt.min(int_rem);
            let add_p = (amt - add_i).min(prin_rem);
            let applied = add_i + add_p;
            if applied <= 0 {
                continue;
            }
            let bill_no = bills[bi].bill_no;
            bills[bi].paid_interest_cents += add_i;
            bills[bi].paid_principal_cents += add_p;
            bills[bi].total_paid_cents += applied;
            let paid_for_due = if fees_count_toward_delinquency {
                bills[bi].paid_interest_cents + bills[bi].paid_principal_cents + bills[bi].paid_fees_cents
            } else {
                bills[bi].paid_interest_cents + bills[bi].paid_principal_cents
            };
            bills[bi].remaining_due_cents = (bills[bi].total_due_cents - paid_for_due).max(0);
            if is_unnamed {
                unnamed_prin_delta = checked_add_i64(unnamed_prin_delta, add_p, "reconcileUnnamedCascade")?;
            } else {
                if let Some(ex) = bills[bi].payments.iter_mut().find(|p| p.deposit_id == dep_id) {
                    ex.allocated_interest_cents += add_i;
                    ex.allocated_principal_cents += add_p;
                    ex.total_cents += applied;
                } else {
                    bills[bi].payments.push(BillPaymentSlice {
                        deposit_id: dep_id.clone(),
                        effective_date: eff_iso.clone(),
                        allocated_fees_cents: 0,
                        allocated_interest_cents: add_i,
                        allocated_principal_cents: add_p,
                        total_cents: applied,
                    });
                }
                bills[bi].split_payment = bills[bi].payments.len() > 1;
                if let Some(t) = traces.iter_mut().find(|t| t.deposit_id == dep_id) {
                    if let Some(a) = t.bill_allocations.iter_mut().find(|a| a.bill_no == bill_no) {
                        a.allocated_interest_cents += add_i;
                        a.allocated_principal_cents += add_p;
                        a.total_cents += applied;
                    } else {
                        t.bill_allocations.push(DepositBillAllocation {
                            bill_no,
                            due_date: bills[bi].due_date.clone(),
                            allocated_fees_cents: 0,
                            allocated_interest_cents: add_i,
                            allocated_principal_cents: add_p,
                            total_cents: applied,
                            bill_remaining_after_cents: bills[bi].remaining_due_cents,
                        });
                    }
                    if !t.bills_touched.contains(&bill_no) {
                        t.bills_touched.push(bill_no);
                    }
                    t.allocated_interest_cents += add_i;
                    t.allocated_principal_cents += add_p;
                    t.net_applied_cents += applied;
                }
            }
            net_prin_delta = checked_add_i64(net_prin_delta, add_p, "reconcilePaidAheadCascade")?;
            amt -= applied;
        }
        // Only leftover excess after filling open bills goes into `unallocated_excess_cents`.
        if amt > 0 {
            if is_unnamed {
                // Keep unnamed opening.paidAheadCents leftover on its origin bill's paid_interest_cents so
                // compute_amortized_payoff_as_of refunds it via prepaid_overpayment_refund without violating INV_CASH_CONSERVATION.
                bills[origin_bi].paid_interest_cents = checked_add_i64(
                    bills[origin_bi].paid_interest_cents,
                    amt,
                    "reconcileUnnamedLeftover",
                )?;
                bills[origin_bi].total_paid_cents = checked_add_i64(
                    bills[origin_bi].total_paid_cents,
                    amt,
                    "reconcileUnnamedLeftover",
                )?;
            } else {
                if let Some(t) = traces.iter_mut().find(|t| t.deposit_id == dep_id) {
                    t.unallocated_excess_cents = checked_add_i64(t.unallocated_excess_cents, amt, "reconcilePaidAheadOverpay")?;
                }
                *total_overpayment_cents = checked_add_i64(*total_overpayment_cents, amt, "reconcilePaidAheadOverpay")?;
            }
        }
    }
    Ok((net_prin_delta, unnamed_prin_delta))
}

/// Splits every payment's lines on the bills into interest and principal like the payment itself was split.
/// `before_refund`: a refund takes back the last bill first. A payment that pays interest first gives its principal
/// back first (decision 0001: "as if only the money that was kept had been paid"), so all of its interest goes on its
/// first bills, and the other way round for a payment that pays principal first. `None` is for the report: up to each
/// bill's own interest, the rest on the last bill (#319 Point 8, #358).
pub(super) fn split_bill_lines_like_payments(
    bills: &mut [ServicingBill],
    traces: &mut [DepositAllocationTrace],
    before_refund: Option<&ServicingLoanInput>,
    charged_early: &[(usize, Ymd, i64)],
) {
    let index: HashMap<u32, usize> = bills.iter().enumerate().map(|(i, b)| (b.bill_no, i)).collect();
    for t in traces.iter_mut() {
        let mut order: Vec<usize> = (0..t.bill_allocations.len()).collect();
        if let Some(loan) = before_refund {
            order.sort_by_key(|&ai| t.bill_allocations[ai].bill_no);
            let principal_first = loan.deposits.iter().find(|d| d.id == t.deposit_id).is_some_and(|d| {
                let parts = payment_order(loan, d);
                let at = |part: &str| parts.iter().position(|p| p == part).unwrap_or(parts.len());
                at("PRINCIPAL") < at("INTEREST")
            });
            if principal_first {
                order.reverse();
            }
        }
        // #358, #377, `MONTHLY_ON_BALANCE`: the interest of a month this payment was charged early goes back with the money of that
        // bill, so it stays there. Only the interest that was due comes first.
        let mut kept_there = vec![0i64; t.bill_allocations.len()];
        let mut int_left = t.allocated_interest_cents.max(0);
        for (ai, a) in t.bill_allocations.iter().enumerate() {
            let month: i64 = charged_early
                .iter()
                .filter(|&&(bi, paid_on, _)| {
                    index.get(&a.bill_no) == Some(&bi) && paid_on.to_iso() == t.effective_date
                })
                .map(|e| e.2.max(0))
                .fold(0i64, i64::saturating_add);
            let cash = a.allocated_interest_cents.saturating_add(a.allocated_principal_cents).max(0);
            kept_there[ai] = month.min(cash).min(int_left);
            int_left -= kept_there[ai];
        }
        // Pass 1 (#319 Point 8): fill each bill's interest up to its scheduled interest first so an
        // earlier bill never absorbs interest earned on a later bill touched by the same deposit.
        let mut rem_after_pass1: Vec<(usize, i64)> = Vec::new();
        for ai in order {
            let a = &mut t.bill_allocations[ai];
            let cash = a.allocated_interest_cents.saturating_add(a.allocated_principal_cents);
            let Some(b) = index.get(&a.bill_no).map(|&i| &mut bills[i]) else {
                continue;
            };
            let Some(line) = b.payments.iter_mut().find(|p| p.deposit_id == t.deposit_id) else {
                continue;
            };
            // Part of an interest-only bill's money may have moved to a later bill (#119): never move more than is there.
            let max_for_bill = if before_refund.is_some() {
                cash
            } else {
                cash.min(
                    a.allocated_interest_cents
                        .saturating_add(b.scheduled_interest_cents.saturating_sub(b.paid_interest_cents).max(0)),
                )
            };
            let own = kept_there[ai].min(max_for_bill);
            let target_int = own + int_left.min(max_for_bill - own);
            let moved = target_int
                .saturating_sub(a.allocated_interest_cents)
                .clamp(-b.paid_interest_cents.max(0), b.paid_principal_cents.max(0));
            a.allocated_interest_cents = a.allocated_interest_cents.saturating_add(moved);
            a.allocated_principal_cents = a.allocated_principal_cents.saturating_sub(moved);
            int_left = int_left.saturating_sub(a.allocated_interest_cents - own).max(0);
            line.allocated_interest_cents = line.allocated_interest_cents.saturating_add(moved);
            line.allocated_principal_cents = line.allocated_principal_cents.saturating_sub(moved);
            b.paid_interest_cents = b.paid_interest_cents.saturating_add(moved);
            b.paid_principal_cents = b.paid_principal_cents.saturating_sub(moved);
            if a.allocated_interest_cents < cash {
                rem_after_pass1.push((ai, cash));
            }
        }
        // Pass 2: if actual deposit interest still exceeds the sum of scheduled interest across all
        // touched bills (e.g., DSI or MOB BY_DAYS late payment), place the remaining interest onto the
        // LATEST touched bill (where the late period accrued) rather than inflating an earlier bill.
        if int_left > 0 {
            for (ai, cash) in rem_after_pass1.into_iter().rev() {
                if int_left <= 0 {
                    break;
                }
                let a = &mut t.bill_allocations[ai];
                let Some(b) = index.get(&a.bill_no).map(|&i| &mut bills[i]) else {
                    continue;
                };
                let Some(line) = b.payments.iter_mut().find(|p| p.deposit_id == t.deposit_id) else {
                    continue;
                };
                let room = (cash - a.allocated_interest_cents).max(0);
                let add = int_left.min(room).min(b.paid_principal_cents.max(0));
                if add > 0 {
                    a.allocated_interest_cents += add;
                    a.allocated_principal_cents -= add;
                    int_left -= add;
                    line.allocated_interest_cents += add;
                    line.allocated_principal_cents -= add;
                    b.paid_interest_cents += add;
                    b.paid_principal_cents -= add;
                }
            }
        }
    }
}

/// The principal in what a bill still asks for: its unpaid fee and interest come first (#140, #145 Small #18).
pub(super) fn open_principal(b: &ServicingBill) -> i64 {
    (b.remaining_due_cents
        - (b.scheduled_fees_cents - b.paid_fees_cents).max(0)
        - (b.scheduled_interest_cents - b.paid_interest_cents).max(0))
    .max(0)
}

/// Adds `interest` and `principal` of a payment to a bill, and to the payment's line for that bill (#140).
pub(super) fn put_on_bill(
    b: &mut ServicingBill,
    deposit_id: &str,
    effective_date: &str,
    touched: &mut Vec<u32>,
    lines: &mut Vec<DepositBillAllocation>,
    interest: i64,
    principal: i64,
) {
    b.paid_interest_cents += interest;
    b.paid_principal_cents += principal;
    b.total_paid_cents += interest + principal;
    if !touched.contains(&b.bill_no) {
        touched.push(b.bill_no);
    }
    let i = lines.iter().position(|a| a.bill_no == b.bill_no).unwrap_or_else(|| {
        lines.push(DepositBillAllocation {
            bill_no: b.bill_no,
            due_date: b.due_date.clone(),
            allocated_fees_cents: 0,
            allocated_interest_cents: 0,
            allocated_principal_cents: 0,
            total_cents: 0,
            bill_remaining_after_cents: 0,
        });
        lines.len() - 1
    });
    let a = &mut lines[i];
    a.allocated_interest_cents += interest;
    a.allocated_principal_cents += principal;
    a.total_cents += interest + principal;
    b.payments.retain(|s| s.deposit_id != deposit_id);
    b.payments.push(BillPaymentSlice {
        deposit_id: deposit_id.to_string(),
        effective_date: effective_date.to_string(),
        allocated_fees_cents: a.allocated_fees_cents,
        allocated_interest_cents: a.allocated_interest_cents,
        allocated_principal_cents: a.allocated_principal_cents,
        total_cents: a.total_cents,
    });
    b.split_payment = b.payments.len() > 1;
}

/// `AMORTIZED`: a payoff also pays principal that no bill due by then asks for. That part goes on the later bills
/// it closed, oldest first; if the loan owes money again, those bills were rebuilt, and it goes on the bill of the
/// payment's own period (#140). Runs last and only fills in what was paid, so no amount owed can change.
pub(super) fn put_closing_payments_on_bills(
    bills: &mut [ServicingBill],
    traces: &mut [DepositAllocationTrace],
    closing_deposits: &[String],
) {
    if closing_deposits.is_empty() {
        return;
    }
    for t in traces.iter_mut().filter(|t| closing_deposits.contains(&t.deposit_id)) {
        let listed = |f: fn(&DepositBillAllocation) -> i64| t.bill_allocations.iter().map(f).sum::<i64>();
        let mut int_left = (t.allocated_interest_cents - listed(|a| a.allocated_interest_cents)).max(0);
        let mut prin_left = (t.allocated_principal_cents
            - t.excess_to_principal_cents
            - listed(|a| a.allocated_principal_cents))
        .max(0);
        for b in bills.iter_mut() {
            let room = (b.total_due_cents - b.total_paid_cents - b.remaining_due_cents).max(0);
            let pi = int_left.min(room).min((b.scheduled_interest_cents - b.paid_interest_cents).max(0));
            let pp = prin_left.min(room - pi);
            if pi + pp > 0 {
                int_left -= pi;
                prin_left -= pp;
                put_on_bill(b, &t.deposit_id, &t.effective_date, &mut t.bills_touched, &mut t.bill_allocations, pi, pp);
            }
        }
        if int_left + prin_left > 0 {
            let own = bills
                .iter()
                .position(|b| b.due_date >= t.effective_date)
                .unwrap_or(bills.len().saturating_sub(1));
            let listed_prin: i64 = bills
                .iter()
                .map(|b| b.scheduled_principal_cents - b.balance_mod_cents)
                .sum();
            let missing = (bills.first().map_or(0, |b| b.opening_balance_cents) - listed_prin).max(0);
            if let Some(b) = bills.get_mut(own) {
                b.scheduled_interest_cents += int_left;
                b.scheduled_principal_cents += prin_left.min(missing);
                b.total_due_cents += int_left + prin_left;
                if b.opening_balance_cents == 0 && b.balance_mod_cents == 0 {
                    b.opening_balance_cents = b.closing_balance_cents + b.scheduled_principal_cents;
                }
                put_on_bill(
                    b,
                    &t.deposit_id,
                    &t.effective_date,
                    &mut t.bills_touched,
                    &mut t.bill_allocations,
                    int_left,
                    prin_left,
                );
            }
        }
    }
}

/// Synchronize `bills[].payments` and `depositTraces[].billAllocations` whenever `rebalance_io_bills`
/// shifted cash forward or backward across interest-only bills (#145 Small #20, #164).
pub(super) fn sync_bill_payment_slices_to_totals(
    bills: &mut [ServicingBill],
    traces: &mut [DepositAllocationTrace],
    non_slice_credits: &[i64],
) {
    let mut trace_idx: HashMap<String, usize> = HashMap::new();
    for (ti, t) in traces.iter().enumerate() {
        trace_idx.insert(t.deposit_id.clone(), ti);
    }
    let mut touched_traces: HashSet<usize> = HashSet::new();
    let mut carry: Vec<(String, String, i64)> = Vec::new();
    let sync_pass = |bills: &mut [ServicingBill],
                     traces: &mut [DepositAllocationTrace],
                     touched_traces: &mut HashSet<usize>,
                     carry: &mut Vec<(String, String, i64)>| {
        for (bi, b) in bills.iter_mut().enumerate() {
            let bill_no = b.bill_no;
            let due_date = b.due_date.clone();
            let target = b
                .total_paid_cents
                .saturating_sub(non_slice_credits.get(bi).copied().unwrap_or(0).max(0))
                .max(0);
            // 1. Apply any carried slices from already-visited bills up to this bill's gap.
            let mut slice_sum: i64 = b.payments.iter().map(|p| p.total_cents).sum();
            if slice_sum < target && !carry.is_empty() {
                let mut need = target - slice_sum;
                let mut ci = 0usize;
                while ci < carry.len() && need > 0 {
                    let take = need.min(carry[ci].2);
                    if take > 0 {
                        let (dep_id, eff_date) = (carry[ci].0.clone(), carry[ci].1.clone());
                        let cur_i: i64 = b.payments.iter().map(|p| p.allocated_interest_cents).sum();
                        let cur_p: i64 = b.payments.iter().map(|p| p.allocated_principal_cents).sum();
                        let cur_f: i64 = b.payments.iter().map(|p| p.allocated_fees_cents).sum();
                        let pi = take.min((b.paid_interest_cents - cur_i).max(0));
                        let pp = (take - pi).min((b.paid_principal_cents - cur_p).max(0));
                        let can_fee = eff_date.as_str() >= b.open_date.as_str();
                        let pf = if can_fee {
                            (take - pi - pp).min((b.paid_fees_cents - cur_f).max(0))
                        } else {
                            0
                        };
                        let placed = pi + pp + pf;
                        let rem_place = take - placed;
                        let (pi, pp, pf) = if rem_place > 0 {
                            let ep = rem_place.min((b.paid_principal_cents - cur_p - pp).max(0));
                            let ei = (rem_place - ep).min((b.paid_interest_cents - cur_i - pi).max(0));
                            (pi + ei, pp + ep, pf + (rem_place - ep - ei))
                        } else {
                            (pi, pp, pf)
                        };
                        if let Some(s) = b.payments.iter_mut().find(|s| s.deposit_id == dep_id) {
                            s.allocated_fees_cents += pf;
                            s.allocated_interest_cents += pi;
                            s.allocated_principal_cents += pp;
                            s.total_cents += take;
                        } else {
                            b.payments.push(BillPaymentSlice {
                                deposit_id: dep_id.clone(),
                                effective_date: eff_date,
                                allocated_fees_cents: pf,
                                allocated_interest_cents: pi,
                                allocated_principal_cents: pp,
                                total_cents: take,
                            });
                        }
                        if let Some(&ti) = trace_idx.get(&dep_id) {
                            touched_traces.insert(ti);
                            let t = &mut traces[ti];
                            if !t.bills_touched.contains(&bill_no) {
                                t.bills_touched.push(bill_no);
                            }
                            if let Some(a) = t.bill_allocations.iter_mut().find(|a| a.bill_no == bill_no) {
                                a.allocated_fees_cents += pf;
                                a.allocated_interest_cents += pi;
                                a.allocated_principal_cents += pp;
                                a.total_cents += take;
                                a.bill_remaining_after_cents = b.remaining_due_cents;
                            } else {
                                t.bill_allocations.push(DepositBillAllocation {
                                    bill_no,
                                    due_date: due_date.clone(),
                                    allocated_fees_cents: pf,
                                    allocated_interest_cents: pi,
                                    allocated_principal_cents: pp,
                                    total_cents: take,
                                    bill_remaining_after_cents: b.remaining_due_cents,
                                });
                            }
                        }
                        carry[ci].2 -= take;
                        need -= take;
                    }
                    if carry[ci].2 == 0 {
                        carry.remove(ci);
                    } else {
                        ci += 1;
                    }
                }
                b.split_payment = b.payments.len() > 1;
                slice_sum = b.payments.iter().map(|p| p.total_cents).sum();
            }
            // 2. Trim any excess slices off this bill and carry them to later (forward) or earlier (backward) bills.
            if slice_sum > target && !b.payments.is_empty() {
                let mut excess = slice_sum - target;
                let mut over_i = (b.payments.iter().map(|p| p.allocated_interest_cents).sum::<i64>()
                    - b.paid_interest_cents)
                    .max(0);
                let mut over_p = (b.payments.iter().map(|p| p.allocated_principal_cents).sum::<i64>()
                    - b.paid_principal_cents)
                    .max(0);
                let mut over_f = (b.payments.iter().map(|p| p.allocated_fees_cents).sum::<i64>()
                    - b.paid_fees_cents)
                    .max(0);
                while excess > 0 {
                    // The payment gives back what the bill has too much of; a fee paid later on top of a full bill stays with its payment (#375).
                    let too_much = |p: &BillPaymentSlice| {
                        p.allocated_principal_cents.clamp(0, over_p)
                            + p.allocated_interest_cents.clamp(0, over_i)
                            + p.allocated_fees_cents.clamp(0, over_f)
                    };
                    let gives = b.payments.iter().rposition(|p| too_much(p) > 0);
                    let Some(last_pos) = gives.or_else(|| b.payments.iter().rposition(|p| p.total_cents > 0)) else {
                        break;
                    };
                    let take = excess.min(match gives {
                        Some(i) => too_much(&b.payments[i]).min(b.payments[i].total_cents),
                        None => b.payments[last_pos].total_cents,
                    });
                    let dep_id = b.payments[last_pos].deposit_id.clone();
                    let eff_date = b.payments[last_pos].effective_date.clone();
                    let mut cut_p = take
                        .min(b.payments[last_pos].allocated_principal_cents.max(0))
                        .min(over_p);
                    let mut cut_i = (take - cut_p)
                        .min(b.payments[last_pos].allocated_interest_cents.max(0))
                        .min(over_i);
                    let mut cut_f = (take - cut_p - cut_i)
                        .min(b.payments[last_pos].allocated_fees_cents.max(0))
                        .min(over_f);
                    over_p -= cut_p;
                    over_i -= cut_i;
                    over_f -= cut_f;
                    let mut rem_cut = take - cut_p - cut_i - cut_f;
                    if rem_cut > 0 {
                        let ep = rem_cut.min((b.payments[last_pos].allocated_principal_cents - cut_p).max(0));
                        cut_p += ep;
                        rem_cut -= ep;
                    }
                    if rem_cut > 0 {
                        let ei = rem_cut.min((b.payments[last_pos].allocated_interest_cents - cut_i).max(0));
                        cut_i += ei;
                        rem_cut -= ei;
                    }
                    if rem_cut > 0 {
                        let ef = rem_cut.min((b.payments[last_pos].allocated_fees_cents - cut_f).max(0));
                        cut_f += ef;
                    }
                    b.payments[last_pos].allocated_interest_cents -= cut_i;
                    b.payments[last_pos].allocated_principal_cents -= cut_p;
                    b.payments[last_pos].allocated_fees_cents -= cut_f;
                    b.payments[last_pos].total_cents -= take;
                    if b.payments[last_pos].total_cents == 0 {
                        b.payments.remove(last_pos);
                    }
                    if let Some(&ti) = trace_idx.get(&dep_id) {
                        touched_traces.insert(ti);
                        let t = &mut traces[ti];
                        if let Some(a) = t.bill_allocations.iter_mut().find(|a| a.bill_no == bill_no) {
                            a.allocated_interest_cents -= cut_i;
                            a.allocated_principal_cents -= cut_p;
                            a.allocated_fees_cents -= cut_f;
                            a.total_cents -= take;
                            a.bill_remaining_after_cents = b.remaining_due_cents;
                        }
                        t.bill_allocations.retain(|a| a.total_cents > 0);
                    }
                    carry.push((dep_id, eff_date, take));
                    excess -= take;
                }
                b.split_payment = b.payments.len() > 1;
            }
        }
    };
    sync_pass(bills, traces, &mut touched_traces, &mut carry);
    if !carry.is_empty() {
        sync_pass(bills, traces, &mut touched_traces, &mut carry);
    }
    // 3. Re-align per-column (principal <-> interest) splits where slice totals match
    //    but an earlier move left `sl_p != paid_principal` / `sl_i != paid_interest` (#164).
    for b in bills.iter_mut() {
        if b.payments.is_empty() {
            continue;
        }
        let bill_no = b.bill_no;
        let sl_p: i64 = b.payments.iter().map(|p| p.allocated_principal_cents).sum();
        let sl_i: i64 = b.payments.iter().map(|p| p.allocated_interest_cents).sum();
        if sl_p > b.paid_principal_cents && sl_i < b.paid_interest_cents {
            let mut shift = (sl_p - b.paid_principal_cents).min(b.paid_interest_cents - sl_i);
            for s in b.payments.iter_mut() {
                if shift <= 0 {
                    break;
                }
                let take = shift.min(s.allocated_principal_cents.max(0));
                if take > 0 {
                    s.allocated_principal_cents -= take;
                    s.allocated_interest_cents += take;
                    if let Some(&ti) = trace_idx.get(&s.deposit_id) {
                        touched_traces.insert(ti);
                        if let Some(a) = traces[ti].bill_allocations.iter_mut().find(|a| a.bill_no == bill_no) {
                            a.allocated_principal_cents -= take;
                            a.allocated_interest_cents += take;
                        }
                    }
                    shift -= take;
                }
            }
        } else if sl_i > b.paid_interest_cents && sl_p < b.paid_principal_cents {
            let mut shift = (sl_i - b.paid_interest_cents).min(b.paid_principal_cents - sl_p);
            for s in b.payments.iter_mut().rev() {
                if shift <= 0 {
                    break;
                }
                let take = shift.min(s.allocated_interest_cents.max(0));
                if take > 0 {
                    s.allocated_interest_cents -= take;
                    s.allocated_principal_cents += take;
                    if let Some(&ti) = trace_idx.get(&s.deposit_id) {
                        touched_traces.insert(ti);
                        if let Some(a) = traces[ti].bill_allocations.iter_mut().find(|a| a.bill_no == bill_no) {
                            a.allocated_interest_cents -= take;
                            a.allocated_principal_cents += take;
                        }
                    }
                    shift -= take;
                }
            }
        }
    }
    // Payments stand in the order they came in. What a bill still asked for after one of them is what is open now
    // plus what the later ones paid.
    for b in bills.iter_mut().filter(|b| b.payments.len() > 1) {
        let of = |s: &BillPaymentSlice| trace_idx.get(&s.deposit_id).copied();
        if !b.payments.iter().any(|s| of(s).is_some_and(|ti| touched_traces.contains(&ti))) {
            continue;
        }
        b.payments.sort_by_key(of);
        let mut open = b.remaining_due_cents;
        for s in b.payments.iter().rev() {
            if let Some(a) = of(s).and_then(|ti| traces[ti].bill_allocations.iter_mut().find(|a| a.bill_no == b.bill_no)) {
                a.bill_remaining_after_cents = open;
            }
            open = open.saturating_add(s.total_cents);
        }
    }
    for ti in touched_traces {
        traces[ti].bill_allocations.sort_by_key(|a| a.bill_no);
        traces[ti].bills_touched.sort();
        traces[ti].bills_touched.dedup();
    }
}

