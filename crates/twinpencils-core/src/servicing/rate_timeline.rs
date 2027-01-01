use super::helpers::{event_known_on, round_whole_period_interest};
use super::types::*;
use crate::calendar::{days_across_anchors, resolve_rate_millionths, DayCountConvention};
use crate::date::Ymd;
use crate::dsi::{accrue_across_rates_and_anchors, AccrualStretchLine};
use crate::rounding::{round_rational, RoundingMode};
use crate::{checked_add_i64, i128_to_i64_checked};

/// Order-independent two-list rate & accrual-suspension timeline (#65, #69).
/// Keeps contract rates (permanent + bounded temporary rates) completely separate from
/// accrual suspension (`ACCRUAL_SUSPEND` / `ACCRUAL_RESUME`) so overlapping events never undo each other.
#[derive(Clone, Debug)]
pub(crate) struct EffectiveRateTimeline {
    pub base_rate_m: i64,
    /// Permanent rate entries: `(effective_date, rate_m, is_explicit, rule)`.
    pub permanent: Vec<(Ymd, i64, bool, RateChangePaymentRule)>,
    /// Temporary rate entries: `(effective_date, until_date, rate_m, rule)`.
    pub temporary: Vec<(Ymd, Ymd, i64, RateChangePaymentRule)>,
    /// Suspension transitions: `(effective_date, is_explicit, suspended)`.
    pub suspensions: Vec<(Ymd, bool, bool)>,
    /// Flattened effective-rate step schedule `[(date, effective_rate_m)]` with zero redundant entries.
    pub effective_schedule: Vec<(Ymd, i64)>,
}

impl EffectiveRateTimeline {
    /// Active permanent contract rate on date `d` (ignoring temporary rates and suspension).
    pub(crate) fn permanent_rate_at(&self, d: Ymd) -> (Option<Ymd>, i64, RateChangePaymentRule) {
        let mut best: Option<(Ymd, bool, i64, RateChangePaymentRule)> = None;
        for &(eff, rm, explicit, rule) in &self.permanent {
            if eff <= d {
                match best {
                    None => best = Some((eff, explicit, rm, rule)),
                    Some((be, bex, _, _)) => {
                        if (eff, explicit) >= (be, bex) {
                            best = Some((eff, explicit, rm, rule));
                        }
                    }
                }
            }
        }
        match best {
            Some((eff, _, rm, rule)) => (Some(eff), rm, rule),
            None => (None, self.base_rate_m, RateChangePaymentRule::Keep),
        }
    }

    /// Active contract rate on date `d` (resolving permanent vs overlapping temporary rates, ignoring suspension).
    /// Returns `(rate_m, active_temp_until, payment_rule, rate_effective_date)`.
    /// Per spec (#106): while a temporary rate is active (`eff <= d && d < until`), it ALWAYS overrides
    /// any permanent rate (including same-day ties and permanent rates starting inside `[eff, until)`).
    /// Once `d >= until`, the latest permanent rate effective on or before `d` governs.
    pub(crate) fn contract_rate_at(
        &self,
        d: Ymd,
    ) -> (i64, Option<Ymd>, RateChangePaymentRule, Option<Ymd>) {
        let mut best_temp: Option<(Ymd, Ymd, i64, RateChangePaymentRule)> = None;
        for &(eff, until, rm, rule) in &self.temporary {
            if eff <= d && d < until {
                match best_temp {
                    None => best_temp = Some((eff, until, rm, rule)),
                    Some((be, _, _, _)) => {
                        if eff >= be {
                            best_temp = Some((eff, until, rm, rule));
                        }
                    }
                }
            }
        }
        if let Some((te, tu, tr, trule)) = best_temp {
            return (tr, Some(tu), trule, Some(te));
        }
        let (perm_eff, perm_rate, perm_rule) = self.permanent_rate_at(d);
        (perm_rate, None, perm_rule, perm_eff)
    }

    /// True iff accrual is suspended on date `d`. Order-independent across `changes`.
    pub(crate) fn is_suspended_at(&self, d: Ymd) -> bool {
        let mut best: Option<(Ymd, bool, bool)> = None;
        for &(eff, explicit, susp) in &self.suspensions {
            if eff <= d {
                match best {
                    None => best = Some((eff, explicit, susp)),
                    Some((be, bex, bs)) => {
                        if (eff, explicit) > (be, bex)
                            || ((eff, explicit) == (be, bex) && susp && !bs)
                        {
                            best = Some((eff, explicit, susp));
                        }
                    }
                }
            }
        }
        best.map(|(_, _, s)| s).unwrap_or(false)
    }

    /// True iff accrual is suspended on any day in `[from, to)` (optionally ignoring events after `agreed_cutoff`).
    pub(crate) fn has_suspension_in_cutoff(&self, from: Ymd, to: Ymd, agreed_cutoff: Option<Ymd>) -> bool {
        if to <= from {
            return false;
        }
        let is_susp_at = |d: Ymd| -> bool {
            let mut best: Option<(Ymd, bool, bool)> = None;
            for &(eff, explicit, susp) in &self.suspensions {
                if eff <= d && agreed_cutoff.is_none_or(|c| eff <= c) {
                    match best {
                        None => best = Some((eff, explicit, susp)),
                        Some((be, bex, bs)) => {
                            if (eff, explicit) > (be, bex)
                                || ((eff, explicit) == (be, bex) && susp && !bs)
                            {
                                best = Some((eff, explicit, susp));
                            }
                        }
                    }
                }
            }
            best.is_some_and(|(_, _, s)| s)
        };
        if is_susp_at(from) {
            return true;
        }
        self.suspensions.iter().any(|&(eff, _, _)| {
            eff > from && eff < to && agreed_cutoff.is_none_or(|c| eff <= c) && is_susp_at(eff)
        })
    }

    /// True iff accrual is suspended on any day in `[from, to)`.
    pub(crate) fn has_suspension_in(&self, from: Ymd, to: Ymd) -> bool {
        self.has_suspension_in_cutoff(from, to, None)
    }

    /// Effective rate on date `d`: `0` if accrual is suspended, otherwise `contract_rate_at(d)`.
    pub(crate) fn effective_rate_at(&self, d: Ymd) -> i64 {
        if self.is_suspended_at(d) {
            0
        } else {
            self.contract_rate_at(d).0
        }
    }
}

/// Shared accrual helper for `MONTHLY_ON_BALANCE` (#211 Small #3, #237, #262, ADR 0007):
/// When `whole_period_share == Some((p_start, p_due, period_ppy, force))` and either `force` is set,
/// the convention uses actual days (`ACTUAL_365`, `ACTUAL_ACTUAL`, `ACTUAL_360`, or `THIRTY_ACTUAL`),
/// `THIRTY_360`/`THIRTY_360_US` has `360 % period_ppy != 0` (`52`/`26`), no anchor day, or an anchored
/// 30/360 period length different from `360 / period_ppy` (e.g. uneven `SEMI_MONTHLY` pairs `[16, 31]`
/// or `[1, 15]`), or `ACTUAL_ACTUAL_ICMA` on semi-monthly periods (`24`), each sub-stretch `[a, b)`
/// inside the whole standard period receives its exact day share of `1 / period_ppy`:
/// `actual_days(a, b) / (actual_days(p_start, p_due) * period_ppy)`.
/// Otherwise delegates directly to `accrue_across_rates_and_anchors`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn mob_accrue_across_rates_and_anchors(
    principal_cents: i64,
    from: Ymd,
    to: Ymd,
    base_rate_m: i64,
    rate_overrides_m: &[(Ymd, i64)],
    convention: DayCountConvention,
    rounding_mode: RoundingMode,
    default_anchor_day: Option<u8>,
    anchor_schedule: &[(Ymd, u8)],
    periods_per_year: u32,
    whole_period_share: Option<(Ymd, Ymd, u32, bool)>,
    mut lines_out: Option<&mut Vec<AccrualStretchLine>>,
    note: Option<&str>,
) -> Result<(i64, i64), String> {
    let uses_actual_share = whole_period_share.is_some_and(|(_, _, _, force)| force)
        || matches!(
            convention,
            DayCountConvention::Actual365
                | DayCountConvention::ActualActual
                | DayCountConvention::Actual360
                | DayCountConvention::ThirtyActual
        )
        || (matches!(
            convention,
            DayCountConvention::Thirty360 | DayCountConvention::Thirty360Us
        ) && whole_period_share.is_some_and(|(p_start, p_due, p_ppy, _)| {
            p_ppy == 0
                || 360 % p_ppy != 0
                || default_anchor_day.is_none()
                || days_across_anchors(
                    p_start,
                    p_due,
                    convention,
                    default_anchor_day,
                    anchor_schedule,
                ) != (360 / p_ppy) as i64
        }))
        || (convention == DayCountConvention::ActualActualIcma
            && whole_period_share.is_some_and(|(_, _, p_ppy, _)| p_ppy == 24));
    if let (true, Some((p_start, p_due, p_ppy, _))) = (uses_actual_share, whole_period_share) {
        let period_days = p_start.days_between(p_due);
        if period_days > 0 && p_ppy > 0 && from >= p_start && to <= p_due {
            if to <= from {
                let end_r = rate_overrides_m
                    .iter()
                    .rev()
                    .find(|&&(rd, _)| rd <= to)
                    .map(|&(_, r)| r)
                    .unwrap_or(base_rate_m);
                return Ok((0, end_r));
            }
            let mut cuts: Vec<Ymd> = rate_overrides_m
                .iter()
                .map(|&(rd, _)| rd)
                .filter(|&rd| rd > from && rd < to)
                .collect();
            cuts.sort();
            cuts.dedup();
            cuts.push(to);
            let mut cur = from;
            let mut total_int = 0i64;
            let mut end_rate_m = base_rate_m;
            for seg_end in cuts {
                if seg_end <= cur {
                    continue;
                }
                let rate_m = rate_overrides_m
                    .iter()
                    .rev()
                    .find(|&&(rd, _)| rd <= cur)
                    .map(|&(_, r)| r)
                    .unwrap_or(base_rate_m);
                end_rate_m = rate_m;
                let seg_days = cur.days_between(seg_end);
                let seg_int = if principal_cents > 0 && rate_m > 0 && seg_days > 0 {
                    let num = (principal_cents as i128)
                        .checked_mul(rate_m as i128)
                        .and_then(|v| v.checked_mul(seg_days as i128))
                        .ok_or_else(|| "MONTHLY_ON_BALANCE period-share interest overflow".to_string())?;
                    let den = 1_000_000i128
                        .checked_mul(period_days as i128)
                        .and_then(|v| v.checked_mul(p_ppy as i128))
                        .ok_or_else(|| "MONTHLY_ON_BALANCE period-share denominator overflow".to_string())?;
                    i128_to_i64_checked(round_rational(num, den, rounding_mode), "mobPeriodShareInt")?
                } else {
                    0
                };
                if let Some(lines) = lines_out.as_deref_mut() {
                    lines.push(AccrualStretchLine {
                        from_date: cur.to_iso(),
                        to_date: seg_end.to_iso(),
                        days: seg_days,
                        principal_cents,
                        annual_rate_bps: (rate_m + 50) / 100,
                        annual_rate_pct: Some((rate_m as f64) / 10_000.0),
                        convention,
                        interest_cents: seg_int,
                        note: note.map(str::to_string),
                    });
                }
                total_int = checked_add_i64(total_int, seg_int, "mobPeriodShareTotalInt")?;
                cur = seg_end;
            }
            return Ok((total_int, end_rate_m));
        }
    }
    accrue_across_rates_and_anchors(
        principal_cents,
        from,
        to,
        base_rate_m,
        rate_overrides_m,
        convention,
        rounding_mode,
        default_anchor_day,
        anchor_schedule,
        periods_per_year,
        lines_out,
        note,
    )
}

#[allow(clippy::too_many_arguments)]
pub(crate) fn mob_whole_period_share_at(
    from_d: Ymd,
    to_d: Ymd,
    p_start: Ymd,
    p_due: Ymd,
    freq: PaymentFrequency,
    anchor: u8,
    sm_pair: [u8; 2],
    forced: bool,
    suspended_in_period: bool,
    whole_period_by_days_extra: bool,
) -> Option<(Ymd, Ymd, u32, bool)> {
    if forced
        || suspended_in_period
        || to_d <= from_d
        || from_d != p_start
        || to_d != p_due
    {
        return None;
    }
    if freq.is_whole_period(p_start, p_due, anchor, sm_pair) {
        Some((p_start, p_due, freq.periods_per_year_u32(), false))
    } else if whole_period_by_days_extra {
        Some((p_start, p_due, freq.periods_per_year_u32(), true))
    } else {
        None
    }
}

/// Minimum calendar length of a standard whole period for `ppy` payments per year.
/// Used to cap `BY_DAYS` partial-period interest inside a standard period (e.g. `BI_WEEKLY`
/// `THIRTY_360` across Feb end where 13 actual days count as 15/360 > 1/26, #327.3) without
/// capping genuinely longer moved/odd periods.
pub(crate) fn std_period_min_days(ppy: u32) -> i64 {
    match ppy {
        52 => 7,
        26 => 14,
        24 => 15,
        12 => 28,
        4 => 90,
        2 => 181,
        1 => 365,
        _ => 0,
    }
}

/// Resolve effective base rate and mid-period rate transitions for `MONTHLY_ON_BALANCE` over `(from, to)`.
/// Returns `(has_mid_split, eff_base_rate_m, eff_transitions)` (#107):
/// - Under `periodLength == BY_DAYS`, splits on all rate transitions strictly inside `(from, to)`.
/// - Under `periodLength == WHOLE`, holds the contract rate active at `from` constant across `(from, to)`
///   and ONLY transitions between that contract rate and `0` on accrual suspension/resumption dates inside `(from, to)`.
///
/// When `agreed_cutoff` is `Some(c)`, suspensions dated `> c` are ignored (used by `#105` trial solver).
pub(crate) fn mob_period_rate_plan(
    timeline: &EffectiveRateTimeline,
    rate_overrides_m: &[(Ymd, i64)],
    effective_base_rate_m: i64,
    from: Ymd,
    to: Ymd,
    period_by_days: bool,
    agreed_cutoff: Option<Ymd>,
) -> (bool, i64, Vec<(Ymd, i64)>) {
    if period_by_days {
        let transitions: Vec<(Ymd, i64)> = rate_overrides_m
            .iter()
            .copied()
            .filter(|&(rd, _)| rd > from && rd < to)
            .collect();
        let has_mid = !transitions.is_empty();
        let base = rate_overrides_m
            .iter()
            .rev()
            .find(|&&(rd, _)| rd <= from)
            .map(|&(_, r)| r)
            .unwrap_or(effective_base_rate_m);
        return (has_mid, base, transitions);
    }
    let is_susp_at = |d: Ymd| -> bool {
        let mut best: Option<(Ymd, bool, bool)> = None;
        for &(eff, explicit, susp) in &timeline.suspensions {
            if eff <= d && agreed_cutoff.is_none_or(|c| eff <= c) {
                match best {
                    None => best = Some((eff, explicit, susp)),
                    Some((be, bex, bs)) => {
                        if (eff, explicit) > (be, bex)
                            || ((eff, explicit) == (be, bex) && susp && !bs)
                        {
                            best = Some((eff, explicit, susp));
                        }
                    }
                }
            }
        }
        best.is_some_and(|(_, _, s)| s)
    };
    // Issue #118: Freeze contract rate at `agreed_cutoff` during trial payment solves.
    let contract_rate = timeline
        .contract_rate_at(agreed_cutoff.map_or(from, |c| from.min(c)))
        .0;
    let mut cur_susp = is_susp_at(from);
    let eff_base = if cur_susp { 0 } else { contract_rate };
    let mut susp_dates: Vec<Ymd> = timeline
        .suspensions
        .iter()
        .map(|&(d, _, _)| d)
        .filter(|&d| d > from && d < to && agreed_cutoff.is_none_or(|c| d <= c))
        .collect();
    susp_dates.sort();
    susp_dates.dedup();
    let mut transitions: Vec<(Ymd, i64)> = Vec::new();
    for sd in susp_dates {
        let next_susp = is_susp_at(sd);
        if next_susp != cur_susp {
            transitions.push((sd, if next_susp { 0 } else { contract_rate }));
            cur_susp = next_susp;
        }
    }
    let has_mid = !transitions.is_empty();
    (has_mid, eff_base, transitions)
}

pub(super) type MobOpenSplit = (Ymd, i64, Option<i64>, Option<i64>, Option<i64>);

pub(super) struct MobProjectedPeriodParams<'a> {
    pub(super) from_d: Ymd,
    pub(super) due_d: Ymd,
    pub(super) bill_period_start: Ymd,
    pub(super) end_prin: i64,
    pub(super) mods: Vec<(Ymd, i64)>,
    /// Optional hand-off split: `(split_date, pre_dc, pre_wps, sched_prin_opt, stub_prin_opt)`.
    pub(super) open_split: Option<MobOpenSplit>,
    pub(super) pf: PaymentFrequency,
    pub(super) anc: u8,
    pub(super) sm_pair: [u8; 2],
    pub(super) anc_opt: Option<u8>,
    pub(super) anchor_schedule: &'a [(Ymd, u8)],
    pub(super) forced_by_days: bool,
    pub(super) waived_in_period: bool,
    pub(super) mob_period_by_days: bool,
    pub(super) extra_prin_by_days: bool,
    pub(super) rate_timeline: &'a EffectiveRateTimeline,
    pub(super) rate_overrides_m: &'a [(Ymd, i64)],
    pub(super) effective_base_rate_m: i64,
    pub(super) convention: DayCountConvention,
    pub(super) rounding_mode: RoundingMode,
}

/// Shared `MONTHLY_ON_BALANCE` projected / woken future bill interest calculator.
/// Used identically by both `project()` and `reopenWakeInt` so conservation holds by construction.
pub(super) fn compute_mob_projected_period_interest(p: MobProjectedPeriodParams<'_>) -> Result<i64, String> {
    let ppy = p.pf.periods_per_year_u32();
    let (has_mid_split, rate_m, eff_rates) = mob_period_rate_plan(
        p.rate_timeline,
        p.rate_overrides_m,
        p.effective_base_rate_m,
        p.from_d,
        p.due_d,
        p.mob_period_by_days,
        None,
    );
    let is_whole_standard = p.pf.is_whole_period(p.from_d, p.due_d, p.anc, p.sm_pair);
    if !p.mods.is_empty() || p.open_split.is_some() {
        let wps = mob_whole_period_share_at(
            p.from_d,
            p.due_d,
            p.bill_period_start,
            p.due_d,
            p.pf,
            p.anc,
            p.sm_pair,
            p.forced_by_days || p.waived_in_period,
            p.rate_timeline.has_suspension_in(p.from_d, p.due_d),
            !p.mob_period_by_days && p.extra_prin_by_days,
        );
        let (sd_start, mut seg_tot) = match p.open_split {
            Some((sd, pre_dc, pre_wps, _, _)) => (
                sd,
                if wps.is_some() {
                    pre_wps.unwrap_or(pre_dc)
                } else {
                    pre_dc
                },
            ),
            None => (p.from_d, 0i64),
        };
        let post_mods: Vec<(Ymd, i64)> = p
            .mods
            .into_iter()
            .filter(|&(md, _)| md > sd_start)
            .collect();
        let delta_sum: i64 = post_mods.iter().map(|&(_, a)| a).sum();
        let mut seg_prin = (p.end_prin - delta_sum).max(0);
        // #204 #6: Exclude zero-day balance changes at `due_d` from the whole-period cap.
        let mut max_seg_prin = seg_prin;
        if let Some((_, _, _, sched_p, stub_p)) = p.open_split {
            if let Some(sp) = sched_p {
                max_seg_prin = max_seg_prin.max(sp);
            }
            if let Some(sp) = stub_p {
                max_seg_prin = max_seg_prin.max(sp);
            }
        }
        let mut seg_cur = sd_start;
        for (md, amt) in post_mods.into_iter().chain(std::iter::once((p.due_d, 0))) {
            if md > seg_cur && seg_prin > 0 {
                let (part, _) = mob_accrue_across_rates_and_anchors(
                    seg_prin,
                    seg_cur,
                    md,
                    rate_m,
                    &eff_rates,
                    p.convention,
                    p.rounding_mode,
                    p.anc_opt,
                    p.anchor_schedule,
                    ppy,
                    wps,
                    None,
                    None,
                )?;
                seg_tot = checked_add_i64(seg_tot, part, "projMobSplitInt")?;
            }
            seg_cur = md;
            seg_prin = checked_add_i64(seg_prin, amt, "projMobSplitPrin")?.max(0);
            if md < p.due_d && seg_prin > max_seg_prin {
                max_seg_prin = seg_prin;
            }
        }
        if !p.mob_period_by_days
            && !p.extra_prin_by_days
            && !has_mid_split
            && !is_whole_standard
            && !p.forced_by_days
        {
            let max_cap = round_whole_period_interest(
                max_seg_prin,
                rate_m,
                ppy,
                p.rounding_mode,
                "projMobWholeCapCents",
            )?;
            if seg_tot > max_cap {
                seg_tot = max_cap;
            }
        }
        Ok(seg_tot)
    } else if (has_mid_split || p.forced_by_days || (p.mob_period_by_days && !is_whole_standard))
        && p.due_d > p.from_d
    {
        let wps = mob_whole_period_share_at(
            p.from_d,
            p.due_d,
            p.bill_period_start,
            p.due_d,
            p.pf,
            p.anc,
            p.sm_pair,
            p.forced_by_days || p.waived_in_period,
            p.rate_timeline.has_suspension_in(p.from_d, p.due_d),
            !p.mob_period_by_days && p.extra_prin_by_days,
        );
        Ok(mob_accrue_across_rates_and_anchors(
            p.end_prin,
            p.from_d,
            p.due_d,
            rate_m,
            &eff_rates,
            p.convention,
            p.rounding_mode,
            p.anc_opt,
            p.anchor_schedule,
            ppy,
            wps,
            None,
            None,
        )?
        .0)
    } else {
        round_whole_period_interest(p.end_prin, rate_m, ppy, p.rounding_mode, "projMobInt")
    }
}

/// Build an order-independent `EffectiveRateTimeline` from loan terms, optional `opening`,
/// `rate_overrides`, and dated `changes` (#65, #69).
pub(crate) fn build_effective_rate_timeline(
    input: &ServicingLoanInput,
    base_rate_m: i64,
    as_known_on: Option<Ymd>,
    clamp_rate_m: &dyn Fn(i64) -> i64,
) -> Result<EffectiveRateTimeline, String> {
    let mut eff_base_rate_m = base_rate_m;
    let mut permanent: Vec<(Ymd, i64, bool, RateChangePaymentRule)> = Vec::new();
    let mut temporary: Vec<(Ymd, Ymd, i64, RateChangePaymentRule)> = Vec::new();
    let mut suspensions: Vec<(Ymd, bool, bool)> = Vec::new();

    if let Some(op) = &input.opening {
        let op_as_of = Ymd::parse(&op.as_of)
            .ok_or_else(|| format!("Invalid opening.asOf: {}", op.as_of))?;
        let mut carried_temp_start: Option<Ymd> = None;
        let mut carried_temp_rate_m: Option<i64> = None;
        if op.temporary_rate_until.is_some() {
            // #195: Detect an active temporary RATE already carried via `changes` / `opening.pendingChanges`
            // so we preserve its true start date, payment rule, and pre-SCRA base rate.
            for ch in &input.changes {
                if let ServicingChange::Rate {
                    effective_date,
                    entered_date,
                    annual_rate_bps,
                    annual_rate_pct,
                    ignore_floor,
                    ignore_cap,
                    until: Some(cu_str),
                    ..
                } = ch
                {
                    if event_known_on(entered_date, as_known_on)? {
                        if let (Some(ce), Some(cu)) = (Ymd::parse(effective_date), Ymd::parse(cu_str)) {
                            if ce <= op_as_of && cu > op_as_of {
                                let raw_m = resolve_rate_millionths(*annual_rate_bps, *annual_rate_pct)?;
                                carried_temp_start = Some(ce);
                                carried_temp_rate_m = Some(clamp_rate_with_flags(
                                    input,
                                    raw_m,
                                    *ignore_floor,
                                    *ignore_cap,
                                ));
                            }
                        }
                    }
                }
            }
        }
        if let Some(p_pct) = op.permanent_annual_rate_pct {
            let pm = clamp_rate_m(resolve_rate_millionths(0, Some(p_pct))?);
            let mut has_deferred_carried_perm = false;
            if let Some(t_start) = carried_temp_start {
                for ch in &input.changes {
                    if let ServicingChange::Rate {
                        effective_date,
                        entered_date,
                        annual_rate_bps,
                        annual_rate_pct,
                        ignore_floor,
                        ignore_cap,
                        until: None,
                        ..
                    } = ch
                    {
                        if event_known_on(entered_date, as_known_on)? {
                            if let Some(pe) = Ymd::parse(effective_date) {
                                if pe >= t_start && pe <= op_as_of {
                                    let raw_m = resolve_rate_millionths(*annual_rate_bps, *annual_rate_pct)?;
                                    if clamp_rate_with_flags(input, raw_m, *ignore_floor, *ignore_cap) == pm {
                                        has_deferred_carried_perm = true;
                                        break;
                                    }
                                }
                            }
                        }
                    }
                }
            }
            if !has_deferred_carried_perm || (input.annual_rate_bps == 0 && input.annual_rate_pct.is_none()) {
                eff_base_rate_m = pm;
                // Inherited rate is non-explicit so an explicit RATE dated on `op_as_of` wins,
                // while an older pending `RATE` (`eff < op_as_of`) cannot clobber it (#168/#169).
                permanent.push((op_as_of, pm, false, RateChangePaymentRule::Keep));
            }
        } else if op.temporary_rate_until.is_none() {
            if let Some(c_pct) = op.current_annual_rate_pct {
                let cm = clamp_rate_m(resolve_rate_millionths(0, Some(c_pct))?);
                eff_base_rate_m = cm;
                permanent.push((op_as_of, cm, false, RateChangePaymentRule::Keep));
            }
        }
        if let (Some(u_str), Some(c_pct)) = (&op.temporary_rate_until, op.current_annual_rate_pct) {
            if !u_str.trim().is_empty() {
                let ud = Ymd::parse(u_str)
                    .ok_or_else(|| format!("Invalid opening.temporaryRateUntil: {}", u_str))?;
                if ud > op_as_of && carried_temp_rate_m.is_none() {
                    let tm = clamp_rate_m(resolve_rate_millionths(0, Some(c_pct))?);
                    temporary.push((op_as_of, ud, tm, RateChangePaymentRule::Keep));
                }
            }
        }
        if op.accrual_suspended {
            let susp_start = op
                .current_period_split_date
                .as_deref()
                .and_then(Ymd::parse)
                .or_else(|| op.interest_charged_through.as_deref().and_then(Ymd::parse))
                .or_else(|| op.current_period_start.as_deref().and_then(Ymd::parse))
                .map(|d| d.min(op_as_of))
                .unwrap_or(op_as_of);
            suspensions.push((susp_start, false, true));
        }
        if let Some(own_pct) = op.current_period_annual_rate_pct {
            let own_m = clamp_rate_m(resolve_rate_millionths(0, Some(own_pct))?);
            if input.billing_model == BillingModel::MonthlyOnBalance
                && carried_temp_rate_m != Some(own_m)
                && own_m != eff_base_rate_m
            {
                // Non-explicit (`false`) so an explicit RATE dated on `op_as_of` still wins (#168 audit fix).
                permanent.push((op_as_of, eff_base_rate_m, false, RateChangePaymentRule::Keep));
                eff_base_rate_m = own_m;
            }
        }
    }

    for r in &input.rate_overrides {
        if !event_known_on(&r.entered_date, as_known_on)? {
            continue;
        }
        let d = Ymd::parse(&r.effective_date)
            .ok_or_else(|| format!("Invalid rate override date: {}", r.effective_date))?;
        let raw_m = resolve_rate_millionths(r.annual_rate_bps, r.annual_rate_pct)?;
        let rm = clamp_rate_with_flags(input, raw_m, r.ignore_floor, r.ignore_cap);
        permanent.push((d, rm, true, RateChangePaymentRule::Recalculate));
    }

    let mut modified_on: Vec<Ymd> = Vec::new();
    for ch in &input.changes {
        match ch {
            ServicingChange::Rate {
                effective_date,
                entered_date,
                annual_rate_bps,
                annual_rate_pct,
                until,
                payment,
                ignore_floor,
                ignore_cap,
                ..
            } => {
                if !event_known_on(entered_date, as_known_on)? {
                    continue;
                }
                let eff = Ymd::parse(effective_date)
                    .ok_or_else(|| format!("Invalid change effectiveDate: {}", effective_date))?;
                let raw_m = resolve_rate_millionths(*annual_rate_bps, *annual_rate_pct)?;
                let rm = clamp_rate_with_flags(input, raw_m, *ignore_floor, *ignore_cap);
                if let Some(u_str) = until {
                    let ud = Ymd::parse(u_str)
                        .ok_or_else(|| format!("Invalid rate change until date: {}", u_str))?;
                    if ud > eff {
                        temporary.push((eff, ud, rm, *payment));
                    }
                } else {
                    permanent.push((eff, rm, true, *payment));
                }
            }
            ServicingChange::AccrualSuspend {
                effective_date,
                entered_date,
                ..
            } => {
                if !event_known_on(entered_date, as_known_on)? {
                    continue;
                }
                let eff = Ymd::parse(effective_date)
                    .ok_or_else(|| format!("Invalid change effectiveDate: {}", effective_date))?;
                suspensions.push((eff, true, true));
            }
            ServicingChange::AccrualResume {
                effective_date,
                entered_date,
                ..
            } => {
                if !event_known_on(entered_date, as_known_on)? {
                    continue;
                }
                let eff = Ymd::parse(effective_date)
                    .ok_or_else(|| format!("Invalid change effectiveDate: {}", effective_date))?;
                suspensions.push((eff, true, false));
            }
            ServicingChange::Modify {
                effective_date,
                entered_date,
                annual_rate_bps,
                annual_rate_pct,
                ignore_floor,
                ignore_cap,
                ..
            } => {
                if !event_known_on(entered_date, as_known_on)? {
                    continue;
                }
                let eff = Ymd::parse(effective_date)
                    .ok_or_else(|| format!("Invalid MODIFY effectiveDate: {}", effective_date))?;
                // Issue #174: A future MODIFY (after snapshotDate) must not trim temporary rates or
                // inject its new rate into the pre-modification schedule.
                let snap_seen = Ymd::parse(&input.snapshot_date);
                if snap_seen.is_some_and(|seen| eff > seen) {
                    continue;
                }
                if annual_rate_pct.is_some() || annual_rate_bps.is_some() {
                    let raw_m = resolve_rate_millionths(
                        annual_rate_bps.unwrap_or(0),
                        *annual_rate_pct,
                    )?;
                    let rm = clamp_rate_with_flags(input, raw_m, *ignore_floor, *ignore_cap);
                    // MODIFY handles its own schedule/payment rebuild directly (#99) and ends any prior
                    // overlapping temporary rate on `eff` so the explicit modification agreement governs (#106).
                    // Collect and apply after the loop so input order never changes the result (#287).
                    modified_on.push(eff);
                    permanent.push((eff, rm, true, RateChangePaymentRule::Keep));
                }
            }
            _ => {}
        }
    }
    for eff in modified_on {
        temporary.retain_mut(|(te, tu, _, _)| {
            if *te < eff && eff < *tu {
                *tu = eff;
            }
            *te != eff
        });
    }

    let mut tl = EffectiveRateTimeline {
        base_rate_m: eff_base_rate_m,
        permanent,
        temporary,
        suspensions,
        effective_schedule: Vec::new(),
    };

    let mut candidate_dates: Vec<Ymd> = Vec::new();
    for &(d, _, _, _) in &tl.permanent {
        candidate_dates.push(d);
    }
    for &(d, u, _, _) in &tl.temporary {
        candidate_dates.push(d);
        candidate_dates.push(u);
    }
    for &(d, _, _) in &tl.suspensions {
        candidate_dates.push(d);
    }
    candidate_dates.sort();
    candidate_dates.dedup();

    let mut prev_r = tl.base_rate_m;
    for d in candidate_dates {
        let r = tl.effective_rate_at(d);
        if r != prev_r || (tl.effective_schedule.is_empty() && r != tl.base_rate_m) {
            tl.effective_schedule.push((d, r));
            prev_r = r;
        }
    }
    Ok(tl)
}

pub(super) fn clamp_rate_with_flags(
    input: &ServicingLoanInput,
    rm: i64,
    ignore_floor: bool,
    ignore_cap: bool,
) -> i64 {
    let mut out = rm;
    if !ignore_floor {
        if let Some(floor) = input.rate_floor_bps {
            out = out.max(floor.saturating_mul(100));
        }
    }
    if !ignore_cap {
        if let Some(cap) = input.rate_cap_bps {
            out = out.min(cap.saturating_mul(100));
        }
    }
    out.clamp(0, 10_000_000)
}

