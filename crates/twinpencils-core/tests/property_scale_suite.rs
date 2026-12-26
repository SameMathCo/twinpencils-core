//! Scalable differential & property-based verification harness for `twinpencils-core`.
//!
//! Default (`TWINPENCILS_PROP_SCALE=1`): 1,000 randomized loan scenarios across 7 independent
//! oracle families (runs in <1s in CI).
//! Scaled (`TWINPENCILS_PROP_SCALE=10`): 10,000 randomized loan scenarios (run nightly with
//! a fresh daily `TWINPENCILS_PROP_SEED` and locally before releases).

use twinpencils_core::calendar::{
    calculate_payoff_quote, compare_calendars, DayCountConvention,
};
use twinpencils_core::date::{days_in_month, is_leap_year, Ymd};
use twinpencils_core::dsi::{
    evaluate_dsi_three_view, replay_dsi_loan, DsiInput, DsiRateSegment, DsiReamortInput,
    DsiReceipt,
};
use twinpencils_core::fee_ledger::{
    replay_fee_ledger, FeeCalculationRule, FeeLedgerContract, FeeLedgerEvent, FeeLedgerInput,
    FeeRuleDefinition,
};
use twinpencils_core::fixed_monthly::try_build_fixed_monthly_schedule;
use twinpencils_core::formal_proofs::certify_servicing_loan;
use twinpencils_core::rounding::{round_rational, RoundingMode};
use twinpencils_core::servicing::{
    evaluate_servicing_loan, AllocationStrategy, BillingModel, PaymentFrequency,
    ServicingBalanceMod, ServicingDeposit, ServicingFeeItem, ServicingLoanInput,
    ServicingRateOverride, ServicingRefund,
};
use twinpencils_core::timing::{
    evaluate_payment_timing, infer_payment_timing_rule, AccrualStartConvention, EffectiveDateRule,
    TimingEvaluationInput,
};

struct Rng(u64);

impl Rng {
    fn from_env(salt: u64) -> Self {
        let base = std::env::var("TWINPENCILS_PROP_SEED")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0x5A1E_9A74_2026_0110_u64);
        let mut r = Self(base ^ salt.wrapping_mul(0x9E37_79B9_7F4A_7C15));
        for _ in 0..4 {
            r.next_u64();
        }
        r
    }

    fn next_u64(&mut self) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mut z = self.0;
        z = (z ^ (z >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        z ^ (z >> 31)
    }

    fn range_i64(&mut self, lo: i64, hi_inclusive: i64) -> i64 {
        let span = (hi_inclusive - lo + 1) as u64;
        lo + (self.next_u64() % span) as i64
    }

    fn range_u32(&mut self, lo: u32, hi_inclusive: u32) -> u32 {
        let span = (hi_inclusive - lo + 1) as u64;
        lo + (self.next_u64() % span) as u32
    }

    fn pick<'a, T>(&mut self, slice: &'a [T]) -> &'a T {
        &slice[(self.next_u64() as usize) % slice.len()]
    }

    fn chance(&mut self, num: u64, den: u64) -> bool {
        (self.next_u64() % den) < num
    }
}

fn prop_scale() -> usize {
    std::env::var("TWINPENCILS_PROP_SCALE")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|&v| v >= 1)
        .unwrap_or(1)
}

fn rand_date(rng: &mut Rng, min_year: i32, max_year: i32) -> Ymd {
    let y = rng.range_i64(min_year as i64, max_year as i64) as i32;
    let m = rng.range_u32(1, 12) as u8;
    let max_d = days_in_month(y, m);
    let d = rng.range_u32(1, max_d as u32) as u8;
    Ymd::new(y, m, d).unwrap()
}

const ALL_CONVS: [DayCountConvention; 7] = [
    DayCountConvention::ActualActual,
    DayCountConvention::ActualActualIcma,
    DayCountConvention::Actual360,
    DayCountConvention::Actual365,
    DayCountConvention::Thirty360,
    DayCountConvention::Thirty360Us,
    DayCountConvention::ThirtyActual,
];

#[allow(clippy::too_many_arguments)]
fn base_servicing_loan(
    id: String,
    start: Ymd,
    snapshot: Ymd,
    principal: i64,
    rate_bps: i64,
    term_months: u32,
    model: BillingModel,
    strategy: AllocationStrategy,
    conv: DayCountConvention,
    mode: RoundingMode,
) -> ServicingLoanInput {
    ServicingLoanInput {
        id,
        name: "PropLoan".into(),
        description: String::new(),
        start_date: start.to_iso(),
        snapshot_date: snapshot.to_iso(),
        principal_cents: principal,
        annual_rate_bps: rate_bps,
        term_months,
        term_extension_months: 0,
        origination_fee_cents: 0,
        billing_model: model,
        allocation_strategy: strategy,
        convention: conv,
        rounding_mode: mode,
        custom_waterfall: vec![],
        rate_overrides: vec![],
        payment_overrides: vec![],
        balance_modifications: vec![],
        per_term_fees: vec![],
        deposits: vec![],
        payment_frequency: PaymentFrequency::Monthly,
        interest_only_periods: 0,
        balloon_payment_cents: None,
        rate_floor_bps: None,
        rate_cap_bps: None,
        skipped_periods: vec![],
        due_date_overrides: vec![],
        convert_excess_to_principal: false,
        pre_bill_days: 0,
        ..Default::default()
    }
}

fn indep_interest_cents(
    principal: i64,
    rate_bps: i64,
    start: Ymd,
    end: Ymd,
    conv: DayCountConvention,
    mode: RoundingMode,
) -> i64 {
    if end <= start || principal <= 0 || rate_bps <= 0 {
        return 0;
    }
    match conv {
        DayCountConvention::Actual360 => {
            let days = start.days_between(end) as i128;
            round_rational((principal as i128) * (rate_bps as i128) * days, 3_600_000, mode) as i64
        }
        DayCountConvention::Actual365 => {
            let days = start.days_between(end) as i128;
            round_rational((principal as i128) * (rate_bps as i128) * days, 3_650_000, mode) as i64
        }
        DayCountConvention::Thirty360 => {
            let d1 = start.day.min(30) as i64;
            let d2 = end.day.min(30) as i64;
            let days = (end.year as i64 - start.year as i64) * 360
                + (end.month as i64 - start.month as i64) * 30
                + (d2 - d1);
            round_rational(
                (principal as i128) * (rate_bps as i128) * (days as i128),
                3_600_000,
                mode,
            ) as i64
        }
        DayCountConvention::ActualActual => {
            let mut leap_days = 0i128;
            let mut common_days = 0i128;
            let mut cur = start;
            while cur < end {
                let next_jan1 = Ymd::new(cur.year + 1, 1, 1).unwrap();
                let seg_end = if next_jan1 < end { next_jan1 } else { end };
                let d = cur.days_between(seg_end) as i128;
                if is_leap_year(cur.year) {
                    leap_days += d;
                } else {
                    common_days += d;
                }
                cur = seg_end;
            }
            let num = (principal as i128) * (rate_bps as i128) * (leap_days * 365 + common_days * 366);
            let den = 10_000i128 * 366 * 365;
            round_rational(num, den, mode) as i64
        }
        _ => unreachable!(),
    }
}

#[test]
fn prop_family_1_exact_fraction_schedule_and_calendar_oracle() {
    let cases = 200 * prop_scale();
    let mut rng = Rng::from_env(1);

    for i in 0..cases {
        let start = rand_date(&mut rng, 2020, 2029);
        let principal = rng.range_i64(1_000, 100_000_000);
        let rate_bps = rng.range_i64(0, 3_600);
        let term = rng.range_u32(1, 360);

        let sched = try_build_fixed_monthly_schedule(start, principal, rate_bps, term)
            .unwrap_or_else(|e| panic!("F1 sched case {}: {}", i, e));
        assert_eq!(sched.schedule.len(), term as usize);
        let mut sum_prin = 0i64;
        let mut sum_int = 0i64;
        let mut prev_close = principal;
        for row in &sched.schedule {
            assert_eq!(row.opening_cents, prev_close);
            assert!(row.principal_cents >= 0 && row.interest_cents >= 0 && row.closing_cents >= 0);
            assert_eq!(row.opening_cents - row.principal_cents, row.closing_cents);
            assert_eq!(row.principal_cents + row.interest_cents, row.payment_cents);
            sum_prin += row.principal_cents;
            sum_int += row.interest_cents;
            prev_close = row.closing_cents;
        }
        assert_eq!(sum_prin, principal);
        assert_eq!(sum_int, sched.total_interest_cents);
        assert_eq!(principal + sum_int, sched.total_payment_cents);
        assert_eq!(prev_close, 0);

        let span_days = rng.range_i64(1, 750);
        let end = start.add_days(span_days);
        let mode = *rng.pick(&RoundingMode::ALL);
        let cal = compare_calendars(&start.to_iso(), &end.to_iso(), principal, rate_bps, mode)
            .unwrap_or_else(|e| panic!("F1 cal case {}: {}", i, e));
        for conv in [
            DayCountConvention::ActualActual,
            DayCountConvention::Actual360,
            DayCountConvention::Actual365,
            DayCountConvention::Thirty360,
        ] {
            let expected = indep_interest_cents(principal, rate_bps, start, end, conv, mode);
            let row = cal.rows.iter().find(|r| r.convention == conv).unwrap();
            assert_eq!(
                row.interest_cents, expected,
                "F1 case {}: calendar {:?} mode {:?} mismatch {} -> {}",
                i, conv, mode, start, end
            );
            let fees = rng.range_i64(0, 50_000);
            let quote = calculate_payoff_quote(
                principal,
                rate_bps,
                &start.to_iso(),
                &end.to_iso(),
                conv,
                mode,
                fees,
            )
            .unwrap();
            assert_eq!(quote.accrued_interest_cents, expected);
            assert_eq!(quote.total_payoff_cents, principal + expected + fees);
        }
    }
}

#[test]
fn prop_family_2_servicing_dsi_differential_and_certificate_oracle() {
    let cases = 250 * prop_scale();
    let mut rng = Rng::from_env(2);

    for i in 0..cases {
        let start = rand_date(&mut rng, 2023, 2026);
        let principal = rng.range_i64(10_000, 5_000_000);
        let rate_bps = rng.range_i64(0, 3_599);
        let term = rng.range_u32(3, 60);
        let conv = *rng.pick(&ALL_CONVS);
        let mode = *rng.pick(&RoundingMode::ALL);
        let snap_days = rng.range_i64(15, 365);
        let snapshot = start.add_days(snap_days);

        let mut loan = base_servicing_loan(
            format!("F2-{}", i),
            start,
            snapshot,
            principal,
            rate_bps,
            term,
            BillingModel::DailySimpleInterest,
            AllocationStrategy::Fifo,
            conv,
            mode,
        );

        let n_rates = rng.range_u32(0, 2);
        let mut dsi_rates = Vec::new();
        for r in 0..n_rates {
            let eff = start.add_days(rng.range_i64(5, snap_days + 40));
            let new_bps = rng.range_i64(0, 3_599);
            loan.rate_overrides.push(ServicingRateOverride {
                effective_date: eff.to_iso(),
                annual_rate_bps: new_bps,
                label: format!("R{}", r),
                ..Default::default()
            });
            dsi_rates.push(DsiRateSegment {
                effective_date: eff.to_iso(),
                annual_rate_bps: new_bps,
                ..Default::default()
            });
        }

        let n_deps = rng.range_u32(0, 5);
        let mut dsi_payments = Vec::new();
        for d in 0..n_deps {
            let dep_date = start.add_days(rng.range_i64(1, snap_days));
            let amt = if rng.chance(1, 5) {
                100
            } else {
                rng.range_i64(500, (principal / 2).max(1_000))
            };
            loan.deposits.push(ServicingDeposit {
                id: format!("D{}", d),
                effective_date: dep_date.to_iso(),
                clearing_date: None,
                amount_cents: amt,
                channel: "ACH".into(),
                active: true,
                is_adhoc_refund: false,
                refunds: vec![],
                note: String::new(),
                ..Default::default()
            });
            dsi_payments.push(DsiReceipt {
                id: format!("D{}", d),
                date: dep_date.to_iso(),
                amount_cents: amt,
                ..Default::default()
            });
        }

        let rep = evaluate_servicing_loan(&loan)
            .unwrap_or_else(|e| panic!("F2 case {} evaluate failed: {}", i, e));
        let dsi = replay_dsi_loan(&DsiInput {
            start_date: start.to_iso(),
            principal_cents: principal,
            annual_rate_bps: rate_bps,
            convention: conv,
            rounding_mode: mode,
            rate_changes: dsi_rates.clone(),
            payments: dsi_payments.clone(),
            due_day: Some(start.day),
            as_of: Some(snapshot.to_iso()),
            ..Default::default()
        })
        .unwrap_or_else(|e| panic!("F2 case {} replay_dsi failed: {}", i, e));

        assert_eq!(rep.summary.remaining_principal_cents, dsi.ending_principal_cents);
        assert_eq!(rep.summary.accrued_interest_to_snapshot_cents, dsi.ending_unpaid_interest_cents);
        assert_eq!(rep.summary.payoff_quote_cents, dsi.payoff_as_of_cents);

        // Issue #15 Case 4: paid in full must NEVER have any bill with remainingDueCents > 0 or daysPastDue > 0
        if rep.highlights.is_paid_in_full {
            for b in &rep.bills {
                assert_eq!(b.remaining_due_cents, 0, "F2 case {} paid-off bill #{} has remainingDue", i, b.bill_no);
                assert_eq!(b.days_past_due, 0, "F2 case {} paid-off bill #{} has daysPastDue", i, b.bill_no);
            }
        }

        let cert = certify_servicing_loan(&loan)
            .unwrap_or_else(|e| panic!("F2 case {} certify failed: {}", i, e));
        assert_eq!(
            cert.status, "CERTIFIED",
            "F2 case {} failed cert: {:?}",
            i,
            cert.invariants.iter().filter(|inv| !inv.passed).collect::<Vec<_>>()
        );
        assert_eq!(cert.invariants.len(), 7);

        let mut with_future = loan.clone();
        let fut_date = snapshot.add_days(rng.range_i64(1, 90));
        with_future.deposits.push(ServicingDeposit {
            id: "FUT_D".into(),
            effective_date: fut_date.to_iso(),
            clearing_date: None,
            amount_cents: 50_000,
            channel: "ACH".into(),
            active: true,
            is_adhoc_refund: false,
            refunds: vec![],
            note: String::new(),
            ..Default::default()
        });
        with_future.rate_overrides.push(ServicingRateOverride {
            effective_date: fut_date.to_iso(),
            annual_rate_bps: 0,
            label: "FutureRate".into(),
            ..Default::default()
        });
        with_future.balance_modifications.push(ServicingBalanceMod {
            id: "FUT_BM".into(),
            effective_date: fut_date.to_iso(),
            amount_cents: -(principal / 3),
            reason: "FutureWriteDown".into(),
            ..Default::default()
        });
        let rep_fut = evaluate_servicing_loan(&with_future).unwrap();
        assert_eq!(rep.summary.remaining_principal_cents, rep_fut.summary.remaining_principal_cents);
        assert_eq!(rep.summary.accrued_interest_to_snapshot_cents, rep_fut.summary.accrued_interest_to_snapshot_cents);
        assert_eq!(rep.summary.payoff_quote_cents, rep_fut.summary.payoff_quote_cents);

        let mut extra_dep = loan.clone();
        let extra_amt = rng.range_i64(100, 100_000);
        let extra_date = start.add_days(rng.range_i64(1, snap_days));
        extra_dep.deposits.push(ServicingDeposit {
            id: "EXTRA".into(),
            effective_date: extra_date.to_iso(),
            clearing_date: None,
            amount_cents: extra_amt,
            channel: "ACH".into(),
            active: true,
            is_adhoc_refund: false,
            refunds: vec![],
            note: String::new(),
            ..Default::default()
        });
        let rep_extra = evaluate_servicing_loan(&extra_dep).unwrap();
        let max_rate = loan
            .rate_overrides
            .iter()
            .map(|r| r.annual_rate_bps)
            .fold(rate_bps, i64::max);
        let days_after = extra_date.days_between(snapshot).max(0) as i128;
        let rt = (max_rate as f64 / 10_000.0) * ((days_after + 5) as f64 / 360.0);
        let max_saved_int = ((extra_amt as f64) * rt.exp_m1()).ceil() as i128 + 25;
        let drop = rep.summary.payoff_quote_cents - rep_extra.summary.payoff_quote_cents;
        assert!(
            drop >= -5 && (drop as i128) <= (extra_amt as i128) + max_saved_int,
            "F2 case {}: payoff drop {} outside [-5, {}]",
            i,
            drop,
            (extra_amt as i128) + max_saved_int
        );

        let mut refunded = extra_dep.clone();
        refunded.deposits.last_mut().unwrap().refunds.push(ServicingRefund {
            id: "REF_EXTRA".into(),
            effective_date: extra_date.to_iso(),
            amount_cents: extra_amt,
            reason: "NSF".into(),
            ..Default::default()
        });
        let rep_ref = evaluate_servicing_loan(&refunded).unwrap();
        assert_eq!(rep_ref.summary.payoff_quote_cents, rep.summary.payoff_quote_cents);
        assert_eq!(certify_servicing_loan(&refunded).unwrap().status, "CERTIFIED");
    }
}

#[test]
fn prop_family_3_servicing_amortized_allocations_and_invariance_oracle() {
    let cases = 250 * prop_scale();
    let mut rng = Rng::from_env(3);

    let strategies = [
        AllocationStrategy::Fifo,
        AllocationStrategy::Lifo,
        AllocationStrategy::EqualDistribution,
        AllocationStrategy::CustomOrder,
    ];
    let waterfalls: [&[&str]; 6] = [
        &["FEES", "INTEREST", "PRINCIPAL"],
        &["INTEREST", "FEES", "PRINCIPAL"],
        &["INTEREST", "PRINCIPAL", "FEES"],
        &["PRINCIPAL", "INTEREST", "FEES"],
        &["PRINCIPAL", "FEES", "INTEREST"],
        &["FEES", "PRINCIPAL", "INTEREST"],
    ];
    let freqs = [
        PaymentFrequency::Monthly,
        PaymentFrequency::SemiMonthly,
        PaymentFrequency::BiWeekly,
        PaymentFrequency::Weekly,
    ];

    for i in 0..cases {
        let start = rand_date(&mut rng, 2023, 2026);
        let principal = rng.range_i64(25_000, 2_000_000);
        let rate_bps = rng.range_i64(0, 2_500);
        let term = rng.range_u32(4, 48);
        let strat = *rng.pick(&strategies);
        let conv = *rng.pick(&ALL_CONVS);
        let mode = *rng.pick(&RoundingMode::ALL);
        let freq = *rng.pick(&freqs);
        let snapshot = start.add_days(rng.range_i64(20, 240));

        let mut loan = base_servicing_loan(
            format!("F3-{}", i),
            start,
            snapshot,
            principal,
            rate_bps,
            term,
            BillingModel::Amortized,
            strat,
            conv,
            mode,
        );
        loan.payment_frequency = freq;
        loan.convert_excess_to_principal = rng.chance(1, 2);
        if strat == AllocationStrategy::CustomOrder {
            loan.custom_waterfall = rng.pick(&waterfalls).iter().map(|s| (*s).to_string()).collect();
        }
        if rng.chance(1, 4) {
            loan.origination_fee_cents = rng.range_i64(1_000, (principal / 20).max(1_000));
        }
        if rng.chance(1, 4) && term >= 6 {
            loan.interest_only_periods = rng.range_u32(1, 2);
        }
        if rng.chance(1, 4) && term >= 6 {
            loan.skipped_periods.push(2);
        }
        if rng.chance(1, 3) {
            loan.per_term_fees.push(ServicingFeeItem {
                period: 1,
                fee_cents: rng.range_i64(500, 5_000),
                label: "Late Fee".into(),
                ..Default::default()
            });
        }
        if rng.chance(1, 3) {
            let mod_date = start.add_days(rng.range_i64(5, 60));
            let delta = rng.range_i64(-(principal / 5), principal / 5);
            loan.balance_modifications.push(ServicingBalanceMod {
                id: "BM1".into(),
                effective_date: mod_date.to_iso(),
                amount_cents: delta,
                reason: "Adjustment".into(),
                ..Default::default()
            });
        }
        let n_deps = rng.range_u32(0, 4);
        for d in 0..n_deps {
            let dep_date = start.add_days(rng.range_i64(1, 200));
            let amt = rng.range_i64(100, (principal / 3).max(500));
            let mut refunds = vec![];
            if rng.chance(1, 4) && dep_date <= snapshot {
                let ref_amt = rng.range_i64(1, amt);
                refunds.push(ServicingRefund {
                    id: format!("RF{}", d),
                    effective_date: dep_date.add_days(rng.range_i64(0, 5)).to_iso(),
                    amount_cents: ref_amt,
                    reason: "PartialRefund".into(),
                    ..Default::default()
                });
            }
            loan.deposits.push(ServicingDeposit {
                id: format!("D{}", d),
                effective_date: dep_date.to_iso(),
                clearing_date: None,
                amount_cents: amt,
                channel: "ACH".into(),
                active: true,
                is_adhoc_refund: false,
                refunds,
                note: String::new(),
                ..Default::default()
            });
        }

        let rep = evaluate_servicing_loan(&loan)
            .unwrap_or_else(|e| panic!("F3 case {} failed: {}", i, e));

        for b in &rep.bills {
            assert_eq!(b.paid_fees_cents + b.paid_interest_cents + b.paid_principal_cents, b.total_paid_cents);
            assert!(b.total_paid_cents <= b.total_due_cents + b.scheduled_fees_cents);
            if rep.highlights.is_paid_in_full {
                assert_eq!(b.remaining_due_cents, 0);
                assert_eq!(b.days_past_due, 0);
                assert_eq!(b.status, "PAID");
            } else if !loan.fees_count_toward_delinquency && b.paid_fees_cents > 0 {
                assert!(b.total_paid_cents <= b.total_due_cents + b.scheduled_fees_cents);
                let due_ok = (b.total_due_cents - b.total_paid_cents).max(0) == b.remaining_due_cents
                    || (b.total_due_cents - (b.paid_interest_cents + b.paid_principal_cents)).max(0)
                        == b.remaining_due_cents;
                assert!(due_ok, "F3-{} bill #{} mismatch: {:?}", i, b.bill_no, b);
            } else {
                assert_eq!((b.total_due_cents - b.total_paid_cents).max(0), b.remaining_due_cents);
            }
        }

        for tr in &rep.deposit_traces {
            if tr.applied_as_of_snapshot {
                assert_eq!(
                    tr.allocated_fees_cents
                        + tr.allocated_interest_cents
                        + tr.allocated_principal_cents,
                    tr.net_applied_cents
                );
                assert_eq!(
                    tr.net_applied_cents + tr.unallocated_excess_cents,
                    tr.gross_amount_cents - tr.refunded_cents
                );
            }
        }

        let cert = certify_servicing_loan(&loan).unwrap();
        assert_eq!(
            cert.status, "CERTIFIED",
            "F3 case {} cert failed: {:?}",
            i,
            cert.invariants.iter().filter(|inv| !inv.passed).collect::<Vec<_>>()
        );

        let mut fut = loan.clone();
        let fut_date = snapshot.add_days(rng.range_i64(1, 60));
        fut.balance_modifications.push(ServicingBalanceMod {
            id: "FUT_BM".into(),
            effective_date: fut_date.to_iso(),
            amount_cents: -(principal / 4),
            reason: "Future".into(),
            ..Default::default()
        });
        fut.deposits.push(ServicingDeposit {
            id: "FUT_D".into(),
            effective_date: fut_date.to_iso(),
            clearing_date: None,
            amount_cents: 10_000,
            channel: "ACH".into(),
            active: true,
            is_adhoc_refund: false,
            refunds: vec![],
            note: String::new(),
            ..Default::default()
        });
        let rep_fut = evaluate_servicing_loan(&fut).unwrap();
        assert_eq!(rep.summary.remaining_principal_cents, rep_fut.summary.remaining_principal_cents);
        assert_eq!(rep.summary.payoff_quote_cents, rep_fut.summary.payoff_quote_cents);

        let mut mod_tila = loan.clone();
        mod_tila.per_term_fees.push(ServicingFeeItem {
            period: 1,
            fee_cents: 25_000,
            label: "Late Fee".into(),
            ..Default::default()
        });
        mod_tila.rate_overrides.push(ServicingRateOverride {
            effective_date: start.add_days(45).to_iso(),
            annual_rate_bps: 0,
            label: "HardshipMod".into(),
            ..Default::default()
        });
        let rep_mod_tila = evaluate_servicing_loan(&mod_tila).unwrap();
        assert_eq!(rep.tila.annual_percentage_rate_bps, rep_mod_tila.tila.annual_percentage_rate_bps);
        assert_eq!(rep.tila.finance_charge_cents, rep_mod_tila.tila.finance_charge_cents);

        // Issue #20: Amortized early payoff overpayment conservation (100%..125% principal)
        if i % 5 == 0 {
            let pay_pct = rng.range_i64(100, 125);
            let pay_amt = principal * pay_pct / 100;
            let ep_start = Ymd::new(2026, 1, rng.range_u32(1, 31) as u8).unwrap();
            let ep_snap = ep_start.add_days(rng.range_i64(10, 120));
            let ep_pay_date = ep_start.add_days(rng.range_i64(1, 10));
            let ep_loan = ServicingLoanInput {
                id: format!("F3-EP-{}", i),
                name: "EarlyPayoff".into(),
                description: String::new(),
                start_date: ep_start.to_iso(),
                snapshot_date: ep_snap.to_iso(),
                principal_cents: principal,
                annual_rate_bps: rate_bps,
                term_months: rng.range_u32(6, 36),
                term_extension_months: 0,
                origination_fee_cents: 0,
                billing_model: BillingModel::Amortized,
                allocation_strategy: AllocationStrategy::Fifo,
                convention: DayCountConvention::Thirty360,
                rounding_mode: RoundingMode::RoundHalfEven,
                custom_waterfall: vec![],
                rate_overrides: vec![],
                payment_overrides: vec![],
                balance_modifications: vec![],
                per_term_fees: vec![],
                deposits: vec![ServicingDeposit {
                    id: "EP1".into(),
                    effective_date: ep_pay_date.to_iso(),
                    clearing_date: None,
                    amount_cents: pay_amt,
                    channel: "ACH".into(),
                    active: true,
                    is_adhoc_refund: false,
                    refunds: vec![],
                    note: String::new(),
                    ..Default::default()
                }],
                payment_frequency: PaymentFrequency::Monthly,
                interest_only_periods: 0,
                balloon_payment_cents: None,
                rate_floor_bps: None,
                rate_cap_bps: None,
                skipped_periods: vec![],
                due_date_overrides: vec![],
                convert_excess_to_principal: false,
                pre_bill_days: 0,
                ..Default::default()
            };
            let ep_rep = evaluate_servicing_loan(&ep_loan).unwrap();
            let ep_cert = certify_servicing_loan(&ep_loan).unwrap();
            assert_eq!(ep_cert.status, "CERTIFIED", "F3 early payoff {} cert failed", i);
            assert_eq!(
                ep_rep.highlights.overpayment_cents,
                ep_rep.summary.unallocated_overpayment_cents
            );
            if ep_rep.highlights.is_paid_in_full {
                // Every dollar above principal + earned interest must surface in unallocated_overpayment_cents
                let due_int: i64 = ep_rep
                    .bills
                    .iter()
                    .filter(|b| Ymd::parse(&b.due_date).unwrap() <= ep_snap)
                    .map(|b| b.scheduled_interest_cents)
                    .sum();
                let max_earned = principal + due_int + (principal * rate_bps / 10_000) / 6;
                if pay_amt > max_earned {
                    assert!(
                        ep_rep.summary.unallocated_overpayment_cents > 0,
                        "F3 early payoff {} hid borrower overpayment (paid={}, principal={}, due_int={})",
                        i, pay_amt, principal, due_int
                    );
                }
            }
        }
    }
}

#[test]
fn prop_family_4_tila_appendix_j_root_verification() {
    let cases = 100 * prop_scale();
    let mut rng = Rng::from_env(4);
    let freqs = [
        PaymentFrequency::Monthly,
        PaymentFrequency::SemiMonthly,
        PaymentFrequency::BiWeekly,
        PaymentFrequency::Weekly,
    ];

    for i in 0..cases {
        let start = rand_date(&mut rng, 2024, 2027);
        let principal = rng.range_i64(50_000, 2_000_000);
        let rate_bps = rng.range_i64(100, 3_000);
        let term = rng.range_u32(3, 60);
        let freq = *rng.pick(&freqs);
        let orig_fee = if rng.chance(1, 2) {
            rng.range_i64(500, (principal / 15).max(500))
        } else {
            0
        };

        let mut loan = base_servicing_loan(
            format!("F4-{}", i),
            start,
            start.add_days(30),
            principal,
            rate_bps,
            term,
            BillingModel::Amortized,
            AllocationStrategy::Fifo,
            DayCountConvention::Thirty360,
            RoundingMode::RoundHalfEven,
        );
        loan.payment_frequency = freq;
        loan.origination_fee_cents = orig_fee;

        let rep = evaluate_servicing_loan(&loan).unwrap();
        let tila = &rep.tila;
        assert_eq!(tila.amount_financed_cents, principal - orig_fee);
        assert_eq!(tila.prepaid_finance_charge_cents, orig_fee);
        assert_eq!(
            tila.total_of_payments_cents - tila.amount_financed_cents,
            tila.finance_charge_cents
        );
        assert!(tila.annual_percentage_rate_pct > 0.0);
        // 26 two-week periods hold only 364 days, and a semi-monthly first period crossing a 31-day month end has
        // 16 actual days vs 15 days of 30/360 interest (#213), so APR with a tiny fee can sit slightly below rate_bps.
        if orig_fee > 0 {
            let mut no_fee_loan = loan.clone();
            no_fee_loan.origination_fee_cents = 0;
            let no_fee_rep = evaluate_servicing_loan(&no_fee_loan).unwrap();
            assert!(
                tila.annual_percentage_rate_pct > no_fee_rep.tila.annual_percentage_rate_pct,
                "F4-{i} {freq:?} orig_fee={orig_fee} did not raise APR: {} vs {}",
                tila.annual_percentage_rate_pct,
                no_fee_rep.tila.annual_percentage_rate_pct
            );
            let first_days = Ymd::parse(&tila.payment_schedule[0].payment_date)
                .map_or(0, |d| start.days_between(d));
            if freq == PaymentFrequency::Monthly
                || (freq == PaymentFrequency::SemiMonthly && first_days <= 15)
            {
                assert!(
                    tila.annual_percentage_rate_bps >= rate_bps,
                    "F4-{i} {freq:?} start={start} first_days={first_days} orig_fee={orig_fee}: {} < {rate_bps}",
                    tila.annual_percentage_rate_bps
                );
            }
        }
        assert!(!tila.formatted_document.contains("initial APR"));
    }
}

#[test]
fn prop_family_5_fee_ledger_conservation_and_counterfactual_monotonicity() {
    let cases = 100 * prop_scale();
    let mut rng = Rng::from_env(5);
    let waterfalls = [
        "INTEREST_FEES_PRINCIPAL",
        "FEES_INTEREST_PRINCIPAL",
        "INTEREST_PRINCIPAL_FEES",
    ];

    for i in 0..cases {
        let principal = rng.range_i64(50_000, 1_000_000);
        let rate_bps = rng.range_i64(300, 2_400);
        let wf = *rng.pick(&waterfalls);
        let cap_fee = rng.range_i64(1_000, 25_000);
        let pmt1 = rng.range_i64(100, principal / 2);
        let pmt2 = if rng.chance(1, 3) {
            principal + 100_000
        } else {
            rng.range_i64(100, principal / 2)
        };
        let part_ref = rng.range_i64(1, cap_fee - 1);

        let make_input = |ref_amt: i64| FeeLedgerInput {
            version: "fee-ledger.v1".into(),
            loan_id: format!("F5-{}", i),
            as_of: "2025-04-02".into(),
            contract: FeeLedgerContract {
                start_date: "2025-01-01".into(),
                principal_cents: principal,
                annual_rate_bps: rate_bps,
                term_months: 12,
                waterfall: wf.into(),
                fee_rules: vec![FeeRuleDefinition {
                    code: "MODIFICATION_FEE".into(),
                    label: "Mod Fee".into(),
                    category: "SERVICING".into(),
                    policy: "PERMIT".into(),
                    calculation: FeeCalculationRule {
                        mode: "FLAT_CENTS".into(),
                        flat_cents: Some(cap_fee),
                        rate_bps: None,
                        min_cents: None,
                        max_cents: Some(cap_fee),
                        tiers: None,
                    },
                    grace_days: None,
                    max_occurrences_per_period: Some(1),
                    max_occurrences_lifetime: Some(1),
                    anti_pyramiding: None,
                    exempt_channels: None,
                    capitalizes_to_principal: true,
                    accrues_interest: true,
                    description: None,
                }],
                annual_rate_pct: None,
            },
            events: vec![
                FeeLedgerEvent::FeeAssess {
                    id: "F1".into(),
                    sequence: 1,
                    effective_date: "2025-01-15".into(),
                    period: 1,
                    fee_code: "MODIFICATION_FEE".into(),
                    amount_cents: cap_fee,
                    channel: None,
                    reason: None,
                },
                FeeLedgerEvent::Payment {
                    id: "P1".into(),
                    sequence: 2,
                    effective_date: "2025-02-01".into(),
                    period: 1,
                    amount_cents: pmt1,
                    channel: None,
                },
                FeeLedgerEvent::Payment {
                    id: "P3".into(),
                    sequence: 3,
                    effective_date: "2025-04-01".into(),
                    period: 3,
                    amount_cents: pmt2,
                    channel: None,
                },
                FeeLedgerEvent::FeeRefund {
                    id: "R1".into(),
                    sequence: 4,
                    effective_date: "2025-04-02".into(),
                    period: 3,
                    fee_id: "F1".into(),
                    amount_cents: ref_amt,
                    mode: "CASH_REFUND".into(),
                    reason: None,
                },
            ],
        };

        let res_part = replay_fee_ledger(&make_input(part_ref));
        assert_eq!(res_part["status"], "CALCULATED", "F5 case {} part failed: {}", i, res_part);
        let t = &res_part["totals"];
        let paid_int: i64 = res_part["steps"]
            .as_array()
            .unwrap()
            .iter()
            .map(|s| s["allocatedInterestCents"].as_i64().unwrap())
            .sum();
        assert_eq!(
            paid_int
                + t["paidFeesCents"].as_i64().unwrap()
                + t["principalPaidCents"].as_i64().unwrap()
                + t["unappliedCashCents"].as_i64().unwrap(),
            pmt1 + pmt2
        );
        assert_eq!(
            t["accruedInterestCents"].as_i64().unwrap() - paid_int,
            t["unpaidInterestCents"].as_i64().unwrap()
        );

        let res_full = replay_fee_ledger(&make_input(cap_fee));
        if res_full["status"] == "CALCULATED" {
            let p_part = res_part["retroactiveAudit"]["phantomInterestCents"].as_i64().unwrap();
            let p_full = res_full["retroactiveAudit"]["phantomInterestCents"].as_i64().unwrap();
            assert!(p_part >= 0 && p_part <= p_full);
        }
    }
}

#[test]
fn prop_family_6_dsi_three_view_partial_payment_and_boundary_oracle() {
    let cases = 50 * prop_scale();
    let mut rng = Rng::from_env(6);

    for i in 0..cases {
        let start = Ymd::new(2025, 1, 1).unwrap();
        let principal = rng.range_i64(100_000, 2_000_000);
        let rate_bps = rng.range_i64(300, 2_400);
        let term = rng.range_u32(6, 36);
        let conv = *rng.pick(&ALL_CONVS);

        // 1. Due-date boundary
        let on_due = evaluate_dsi_three_view(&DsiReamortInput {
            start_date: start.to_iso(),
            as_of_date: "2025-02-01".into(),
            principal_cents: principal,
            annual_rate_bps: rate_bps,
            term_months: term,
            convention: conv,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: vec![],
            payments: vec![],
            annual_rate_pct: None,
        })
        .unwrap();
        assert_ne!(on_due.rows[0].term_status, "DELINQUENT");

        // 2. Partial $1 payments never mark PAID
        let partial_rep = evaluate_dsi_three_view(&DsiReamortInput {
            start_date: start.to_iso(),
            as_of_date: "2025-04-15".into(),
            principal_cents: principal,
            annual_rate_bps: rate_bps,
            annual_rate_pct: None,
            term_months: term,
            convention: conv,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: vec![],
            payments: vec![
                DsiReceipt { id: "P1".into(), date: "2025-02-01".into(), amount_cents: 100, ..Default::default() },
                DsiReceipt { id: "P2".into(), date: "2025-03-01".into(), amount_cents: 100, ..Default::default() },
                DsiReceipt { id: "P3".into(), date: "2025-04-01".into(), amount_cents: 100, ..Default::default() },
            ],
        })
        .unwrap();
        for row in partial_rep.rows.iter().take(3) {
            assert_eq!(row.term_status, "DELINQUENT");
        }
        assert!(partial_rep.ending_unpaid_interest_cents > 0);

        // 3. Issue #16: two partial payments in term 1 match replay_dsi_loan bit-exact
        let p_a = rng.range_i64(1_000, (principal / 5).max(2_000));
        let p_b = rng.range_i64(100, 1_000);
        let two_parts = vec![
            DsiReceipt { id: "PA".into(), date: "2025-01-05".into(), amount_cents: p_a, ..Default::default() },
            DsiReceipt { id: "PB".into(), date: "2025-01-28".into(), amount_cents: p_b, ..Default::default() },
        ];
        let tv_two = evaluate_dsi_three_view(&DsiReamortInput {
            start_date: start.to_iso(),
            as_of_date: "2025-03-15".into(),
            principal_cents: principal,
            annual_rate_bps: rate_bps,
            term_months: term,
            convention: conv,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: vec![],
            payments: two_parts.clone(),
            annual_rate_pct: None,
        })
        .unwrap();
        let dsi_two = replay_dsi_loan(&DsiInput {
            start_date: start.to_iso(),
            principal_cents: principal,
            annual_rate_bps: rate_bps,
            convention: conv,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: vec![],
            payments: two_parts,
            as_of: Some("2025-02-01".into()),
            ..Default::default()
        })
        .unwrap();
        if tv_two.rows[0].term_status != "PAID" {
            assert_eq!(
                tv_two.rows[0].re_amortized_interest_cents, dsi_two.total_accrued_interest_cents,
                "F6 case {}: two partial payments term-1 interest {} != replay_dsi_loan {}",
                i, tv_two.rows[0].re_amortized_interest_cents, dsi_two.total_accrued_interest_cents
            );
        }

        // 4. Issue #20: missed + resumed payments delinquency count matches evaluate_servicing_loan
        if term >= 12 && i % 5 == 0 {
            let sched_m = try_build_fixed_monthly_schedule(start, principal, rate_bps, term).unwrap();
            let miss_start = rng.range_u32(2, 5) as usize;
            let miss_count = rng.range_u32(2, 5) as usize;
            let paid_resumed: Vec<DsiReceipt> = sched_m
                .schedule
                .iter()
                .take(10)
                .enumerate()
                .filter(|(idx, _)| {
                    let pno = idx + 1;
                    pno < miss_start || pno >= miss_start + miss_count
                })
                .map(|(_, r)| DsiReceipt {
                    id: r.due_date.clone(),
                    date: r.due_date.clone(),
                    amount_cents: sched_m.regular_payment_cents,
                    ..Default::default()
                })
                .collect();
            let as_of_resumed = start.add_months(10, Some(start.day)).add_days(10);
            let tv_res = evaluate_dsi_three_view(&DsiReamortInput {
                start_date: start.to_iso(),
                as_of_date: as_of_resumed.to_iso(),
                principal_cents: principal,
                annual_rate_bps: rate_bps,
                term_months: term,
                convention: conv,
                rounding_mode: RoundingMode::RoundHalfEven,
                rate_changes: vec![],
                payments: paid_resumed,
                annual_rate_pct: None,
            })
            .unwrap();
            assert_eq!(
                tv_res.delinquent_term_count, miss_count,
                "F6 case {}: missed {} payments (from #{}) reported {} delinquent terms",
                i, miss_count, miss_start, tv_res.delinquent_term_count
            );
        }
    }
}

#[test]
fn prop_family_7_payment_timing_dsi_parity_and_holiday_oracle() {
    let cases = 50 * prop_scale();
    let mut rng = Rng::from_env(7);

    for i in 0..cases {
        let orig = rand_date(&mut rng, 2024, 2029);
        let pay_offset = rng.range_i64(2, 20);
        let pay_day = orig.add_days(pay_offset);
        let end_day = pay_day.add_days(rng.range_i64(5, 25));
        let principal = rng.range_i64(50_000, 5_000_000);
        let rate_bps = rng.range_i64(100, 3_000);
        let payment = rng.range_i64(1_000, (principal / 2).max(1_000));
        let hour = rng.range_u32(8, 22);
        let minute = rng.range_u32(0, 59);

        let input = TimingEvaluationInput {
            origination_date: orig.to_iso(),
            period_end_date: end_day.to_iso(),
            payment_captured_at: format!("{}T{:02}:{:02}:00-05:00", pay_day.to_iso(), hour, minute),
            principal_cents: principal,
            payment_amount_cents: payment,
            annual_rate_bps: rate_bps,
            cutoff_hour: 17,
            cutoff_minute: 0,
            accrual_start: AccrualStartConvention::Day0InclusiveHalfOpen,
            ledger_tz_offset_minutes: Some(-300),
            custom_holidays: vec![],
            annual_rate_pct: None,
            convention: None,
            holiday_calendar: twinpencils_core::timing::HolidayCalendar::default(),
        };

        let rep = evaluate_payment_timing(&input).unwrap();
        let z0 = rep.outcomes.iter().find(|o| o.rule == EffectiveDateRule::SameDayZerothHour).unwrap();
        let intra = rep.outcomes.iter().find(|o| o.rule == EffectiveDateRule::IntradayProRata).unwrap();
        let eod = rep.outcomes.iter().find(|o| o.rule == EffectiveDateRule::SameDayEndOfDay).unwrap();
        assert!(
            z0.total_interest_cents <= eod.total_interest_cents + 1
                && intra.total_interest_cents >= z0.total_interest_cents - 1
                && intra.total_interest_cents <= eod.total_interest_cents + 1,
            "F7 case {}: ordering violated z0={} intra={} eod={}",
            i,
            z0.total_interest_cents,
            intra.total_interest_cents,
            eod.total_interest_cents
        );

        let dsi = replay_dsi_loan(&DsiInput {
            start_date: orig.to_iso(),
            principal_cents: principal,
            annual_rate_bps: rate_bps,
            convention: DayCountConvention::ActualActual,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: vec![],
            payments: vec![DsiReceipt {
                id: "P1".into(),
                date: pay_day.to_iso(),
                amount_cents: payment,
                ..Default::default()
            }],
            as_of: Some(end_day.to_iso()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(z0.total_interest_cents, dsi.total_accrued_interest_cents);

        let foren = infer_payment_timing_rule(&input, dsi.total_accrued_interest_cents).unwrap();
        assert!(!foren.exact_matches.is_empty());
        assert!(!foren.diagnosis.to_lowercase().contains("unlawful"));
    }
}

#[test]
fn prop_family_8_issues_23_29_30_31_32_37_servicing_invariants() {
    let cases = 150 * prop_scale();
    let mut rng = Rng::from_env(8);

    for i in 0..cases {
        let start = rand_date(&mut rng, 2024, 2026);
        let principal = rng.range_i64(50_000, 3_000_000);
        let rate_bps = rng.range_i64(600, 3_600);
        let term = rng.range_u32(6, 36);
        let model = if rng.chance(1, 2) {
            BillingModel::DailySimpleInterest
        } else {
            BillingModel::Amortized
        };
        let conv = if rng.chance(1, 3) {
            DayCountConvention::ActualActualIcma
        } else {
            *rng.pick(&ALL_CONVS)
        };
        let mode = *rng.pick(&RoundingMode::ALL);

        // 1. #23 + #32: On-time borrower with random dated late fee & low agreed payment NEVER shows past due
        let mut on_time = base_servicing_loan(
            format!("F8-OT-{}", i),
            start,
            start.add_months(3, Some(start.day)).add_days(5),
            principal,
            rate_bps,
            term,
            model,
            AllocationStrategy::Fifo,
            conv,
            mode,
        );
        let probe = evaluate_servicing_loan(&on_time).unwrap();
        let low_pmt = (probe.summary.regular_payment_cents / 3).max(500);
        if rng.chance(1, 2) {
            on_time.contract_payment_cents = Some(low_pmt);
        }
        let sched_probe = evaluate_servicing_loan(&on_time).unwrap();
        for b in sched_probe.bills.iter().take(3) {
            on_time.deposits.push(ServicingDeposit {
                id: format!("OT-{}", b.bill_no),
                effective_date: b.due_date.clone(),
                amount_cents: b.total_due_cents,
                ..Default::default()
            });
        }
        on_time.fees.push(twinpencils_core::servicing::ServicingDatedFee {
            id: "F1".into(),
            effective_date: start.add_days(20).to_iso(),
            amount_cents: rng.range_i64(500, 3_500),
            kind: twinpencils_core::servicing::DatedFeeKind::Late,
            label: "Late".into(),
            waived_date: None,
            entered_date: None,
            waive_entered_date: None,
            bill_due_date: None,
        });
        let ot_rep = evaluate_servicing_loan(&on_time).unwrap();
        assert_eq!(ot_rep.summary.total_past_due_cents, 0, "F8 case {}: on-time borrower past due!", i);
        let ot_cert = certify_servicing_loan(&on_time).unwrap();
        assert_eq!(
            ot_cert.status, "CERTIFIED",
            "F8 OT case {} ({:?}/{:?}) cert failed: {:?}",
            i,
            model,
            conv,
            ot_cert.invariants.iter().filter(|inv| !inv.passed).collect::<Vec<_>>()
        );

        // 2. #29: convertExcessToPrincipal -> extra on Bill 1 + missed Bill 2 MUST show Bill 2 past due
        let mut ex_loan = base_servicing_loan(
            format!("F8-EX-{}", i),
            start,
            start.add_months(2, Some(start.day)).add_days(5),
            principal,
            rate_bps,
            term,
            model,
            AllocationStrategy::Fifo,
            conv,
            mode,
        );
        ex_loan.convert_excess_to_principal = true;
        let b1_due = probe.bills[0].due_date.clone();
        let b1_amt = probe.bills[0].total_due_cents;
        let extra = rng.range_i64(b1_amt + 1_000, (principal / 2).max(b1_amt + 2_000));
        ex_loan.deposits.push(ServicingDeposit {
            id: "EX1".into(),
            effective_date: b1_due,
            amount_cents: extra,
            ..Default::default()
        });
        let ex_rep = evaluate_servicing_loan(&ex_loan).unwrap();
        if !ex_rep.highlights.is_paid_in_full {
            assert!(
                ex_rep.summary.total_past_due_cents > 0,
                "F8 case {} ({:?}): missed Bill 2 after excess-to-principal showed $0 past due!",
                i, model
            );
        }
        let ex_cert = certify_servicing_loan(&ex_loan).unwrap();
        assert_eq!(
            ex_cert.status, "CERTIFIED",
            "F8 EX case {} ({:?}/{:?}) cert failed: {:?}",
            i,
            model,
            conv,
            ex_cert.invariants.iter().filter(|inv| !inv.passed).collect::<Vec<_>>()
        );

        // 3. #30: Amortized early payoff quote stays $0 & overpayment constant on later snapshot dates
        if i % 3 == 0 {
            let pay_d = start.add_days(rng.range_i64(10, 45));
            let mut ep = base_servicing_loan(
                format!("F8-EP-{}", i),
                start,
                pay_d,
                principal,
                rate_bps,
                term,
                BillingModel::Amortized,
                AllocationStrategy::Fifo,
                conv,
                mode,
            );
            let q = evaluate_servicing_loan(&ep).unwrap().summary.payoff_quote_cents;
            let over = rng.range_i64(0, 10_000);
            ep.deposits.push(ServicingDeposit {
                id: "PO".into(),
                effective_date: pay_d.to_iso(),
                amount_cents: q + over,
                ..Default::default()
            });
            let r1 = evaluate_servicing_loan(&ep).unwrap();
            let mut ep_later = ep.clone();
            ep_later.snapshot_date = pay_d.add_days(rng.range_i64(30, 180)).to_iso();
            let r2 = evaluate_servicing_loan(&ep_later).unwrap();
            assert_eq!(r1.summary.payoff_quote_cents, 0);
            assert_eq!(r2.summary.payoff_quote_cents, 0, "F8 case {}: early payoff re-accrued!", i);
            assert_eq!(r1.summary.unallocated_overpayment_cents, over);
            assert_eq!(r2.summary.unallocated_overpayment_cents, over);
            assert_eq!(certify_servicing_loan(&ep_later).unwrap().status, "CERTIFIED");
        }
    }
}
