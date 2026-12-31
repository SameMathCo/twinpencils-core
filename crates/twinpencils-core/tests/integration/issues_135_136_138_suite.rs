//! Comprehensive regression suite for GitHub Issues #135, #136, and #138.
//!
//! Covers:
//! - #135:
//!   - Exact 4-row post-payoff table across all 3 models (per-term fees $0, dated $25 fee,
//!     +$20 interestAdjustment, +$500 advance -> $502.50 / $505.00 / $535.00), plus repayment
//!     re-closure and negative -$20 interestAdjustment warning (`POST_PAYOFF_INTEREST_CREDIT`).
//!   - Exact `preBillDays: 15` 3-day payoff table (02-10, 02-20, 03-01) across all 3 models
//!     and both `feesCountTowardDelinquency: false/true`.
//!   - Post-payoff randomized sweep: 60 loans × 4 post-payoff scenarios × 3 models.
//!   - `preBillDays` + fees + missed bills payoff-today sweep: 200 loans across all 3 models.
//! - #136:
//!   - Exact 6-row mid-month balance-change / forgive / paid-ahead table across AMORTIZED and MOB `BY_DAYS`.
//!   - Full 10×10 `samemonth` pairwise action matrix in AMORTIZED and MOB (incl. `SET_ASIDE` + extra principal cert).
//!   - Randomized mid-month advance / reduction / forgive / paid-ahead + rebuild sweep: 60 loans.
//! - #138:
//!   - Exact 9-row open-bills closure table (A–I) across all 3 models, verifying zero `hidden_future_fee`
//!     skip, Row B last bill $1,205.53 & exact `totalScheduledInterestCents` ($661.86 AMORTIZED / $678.92 DSI/MOB),
//!     and Row C `customWaterfall: ['PRINCIPAL','INTEREST','FEES']` `CERTIFIED` across all 3 models!
//!   - Randomized open-bills closure sweep: 300 diverse loans across all models, fees, waterfalls,
//!     `preBillDays`, skips, missed bills, forgive, set-aside, rate changes, frequencies & conventions.

use twinpencils_core::calendar::DayCountConvention;
use twinpencils_core::date::{days_in_month, Ymd};
use twinpencils_core::formal_proofs::certify_servicing_loan;
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{
    evaluate_servicing_loan, AllocationStrategy, BillingModel, DatedFeeKind, PartialMonthRule,
    PaymentFrequency, RateChangePaymentRule, ServicingBalanceMod, ServicingChange, ServicingDatedFee,
    ServicingDeposit, ServicingFeeItem, ServicingInterestAdjustment, ServicingLoanInput,
    ServicingPaymentOverride, ServicingRateOverride, SetAsideDueOn, TermChangePaymentRule,
};

const ALL_MODELS: [BillingModel; 3] = [
    BillingModel::DailySimpleInterest,
    BillingModel::MonthlyOnBalance,
    BillingModel::Amortized,
];

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        let mut r = Self(seed);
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

    fn range_i64(&mut self, lo: i64, hi: i64) -> i64 {
        let span = (hi - lo + 1) as u64;
        lo + (self.next_u64() % span) as i64
    }

    fn range_u32(&mut self, lo: u32, hi: u32) -> u32 {
        let span = (hi - lo + 1) as u64;
        lo + (self.next_u64() % span) as u32
    }

    fn chance(&mut self, num: u64, den: u64) -> bool {
        (self.next_u64() % den) < num
    }
}

fn month_iso(start_y: i32, start_m: u8, delta: i32, day: u8) -> String {
    let total = start_y * 12 + (start_m as i32 - 1) + delta;
    let ny = total.div_euclid(12);
    let nm = (total.rem_euclid(12) + 1) as u8;
    let dim = days_in_month(ny, nm);
    format!("{:04}-{:02}-{:02}", ny, nm, day.min(dim))
}

fn base_loan(bm: BillingModel, snap: &str) -> ServicingLoanInput {
    ServicingLoanInput {
        id: "L".into(),
        name: "L".into(),
        start_date: "2026-01-01".into(),
        snapshot_date: snap.into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1200,
        annual_rate_pct: Some(12.0),
        term_months: 12,
        billing_model: bm,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfUp,
        ..Default::default()
    }
}

fn dep(id: &str, eff: &str, cents: i64) -> ServicingDeposit {
    ServicingDeposit {
        id: id.into(),
        effective_date: eff.into(),
        amount_cents: cents,
        active: true,
        ..Default::default()
    }
}

fn dep_prin(id: &str, eff: &str, cents: i64) -> ServicingDeposit {
    ServicingDeposit {
        id: id.into(),
        effective_date: eff.into(),
        amount_cents: cents,
        active: true,
        apply_to: vec!["PRINCIPAL".into()],
        ..Default::default()
    }
}

fn per_term_fees_all(term: u32, fee_cents: i64) -> Vec<ServicingFeeItem> {
    (1..=term)
        .map(|p| ServicingFeeItem {
            period: p,
            fee_cents,
            label: "Service".into(),
            ..Default::default()
        })
        .collect()
}

fn assert_certified(input: &ServicingLoanInput, ctx: &str) {
    let cert = certify_servicing_loan(input)
        .unwrap_or_else(|e| panic!("{ctx}: certify_servicing_loan failed: {e}"));
    if cert.status != "CERTIFIED" {
        let failed: Vec<String> = cert
            .invariants
            .iter()
            .filter(|inv| !inv.passed)
            .map(|inv| format!("{}: {}", inv.id, inv.detail))
            .collect();
        panic!(
            "{ctx}: expected CERTIFIED, got {} ({:?}) input={}",
            cert.status,
            failed,
            serde_json::to_string(input).unwrap_or_default()
        );
    }
}

fn assert_open_bills_close(input: &ServicingLoanInput, ctx: &str) -> (i64, i64, i64) {
    let rep = evaluate_servicing_loan(input).unwrap_or_else(|e| panic!("{ctx}: eval failed: {e}"));
    let open: Vec<_> = rep.bills.iter().filter(|b| b.remaining_due_cents > 0).collect();
    if open.is_empty() {
        return (0, rep.summary.payoff_quote_cents, rep.summary.unallocated_overpayment_cents);
    }
    let last_due = open.iter().map(|b| b.due_date.as_str()).max().unwrap();
    let end_day = if last_due > input.snapshot_date.as_str() {
        last_due
    } else {
        input.snapshot_date.as_str()
    };
    let mut replay = input.clone();
    replay.snapshot_date = end_day.to_string();
    for b in &open {
        let pay_d = if b.due_date.as_str() > input.snapshot_date.as_str() {
            b.due_date.clone()
        } else {
            input.snapshot_date.clone()
        };
        replay.deposits.push(dep(
            &format!("pay_bill_{}", b.bill_no),
            &pay_d,
            b.remaining_due_cents,
        ));
    }
    let end = evaluate_servicing_loan(&replay)
        .unwrap_or_else(|e| panic!("{ctx}: replay eval failed: {e}"));
    let extra_overpay = end.summary.unallocated_overpayment_cents - rep.summary.unallocated_overpayment_cents;
    assert_eq!(
        end.summary.payoff_quote_cents, 0,
        "{ctx}: open bills paid as listed leave payoff={}¢ on {end_day} (last bill due={}, totalDue={}¢) input={}",
        end.summary.payoff_quote_cents,
        open.last().unwrap().due_date,
        open.last().unwrap().total_due_cents,
        serde_json::to_string(input).unwrap_or_default()
    );
    assert_eq!(
        extra_overpay, 0,
        "{ctx}: open bills paid as listed overpay by {}¢ on {end_day} (last bill due={}, totalDue={}¢) input={}",
        extra_overpay,
        open.last().unwrap().due_date,
        open.last().unwrap().total_due_cents,
        serde_json::to_string(input).unwrap_or_default()
    );
    (
        open.last().unwrap().total_due_cents,
        end.summary.payoff_quote_cents,
        extra_overpay,
    )
}

// =========================================================================
// ISSUE #135: Post-payoff fees, preBillDays payoff, post-payoff reopening
// =========================================================================

#[test]
fn issue_135_exact_post_payoff_table_all_models() {
    for &bm in &ALL_MODELS {
        let feb = dep("p1", "2026-02-01", 88849);
        let mk_base = |snap: &str| {
            let mut l = base_loan(bm, snap);
            l.deposits = vec![feb.clone()];
            l
        };

        // 1. Per-term $5.00 fee in every bill: paid off 03-01 -> stays $0.00 / paid in full
        for &fees_on_top in &[false, true] {
            let mut l = mk_base("2026-03-01");
            l.per_term_fees = per_term_fees_all(12, 500);
            l.fees_count_toward_delinquency = fees_on_top;
            let q = evaluate_servicing_loan(&l).unwrap().summary.payoff_quote_cents;
            l.deposits.push(dep("p2", "2026-03-01", q));
            for &day in &["2026-03-01", "2026-04-16", "2026-05-01", "2026-11-01"] {
                l.snapshot_date = day.into();
                let r = evaluate_servicing_loan(&l).unwrap();
                assert_eq!(r.summary.payoff_quote_cents, 0, "#135 row1 {bm:?} on_top={fees_on_top} {day}");
                assert!(r.highlights.is_paid_in_full, "#135 row1 {bm:?} on_top={fees_on_top} {day}");
                assert_eq!(r.summary.unallocated_overpayment_cents, 0);
                assert_certified(&l, &format!("#135 row1 {bm:?} on_top={fees_on_top} {day}"));
            }
        }

        // 2. Dated $25.00 fee on 04-10 after 03-01 payoff -> $25.00 owed, then re-closes cleanly
        {
            let mut l = mk_base("2026-03-01");
            l.fees = vec![ServicingDatedFee {
                id: "F".into(),
                effective_date: "2026-04-10".into(),
                amount_cents: 2500,
                kind: DatedFeeKind::Other,
                ..Default::default()
            }];
            let q = evaluate_servicing_loan(&l).unwrap().summary.payoff_quote_cents;
            l.deposits.push(dep("p2", "2026-03-01", q));
            for &day in &["2026-04-16", "2026-05-01", "2026-11-01"] {
                l.snapshot_date = day.into();
                let r = evaluate_servicing_loan(&l).unwrap();
                assert_eq!(r.summary.payoff_quote_cents, 2500, "#135 row2 {bm:?} {day}");
                assert!(!r.highlights.is_paid_in_full, "#135 row2 {bm:?} {day}");
                assert_certified(&l, &format!("#135 row2 {bm:?} {day}"));
                assert_open_bills_close(&l, &format!("#135 row2 close {bm:?} {day}"));
            }
            // Re-close by paying $25.00 on 04-20
            l.deposits.push(dep("p3", "2026-04-20", 2500));
            l.snapshot_date = "2026-05-01".into();
            let r_closed = evaluate_servicing_loan(&l).unwrap();
            assert_eq!(r_closed.summary.payoff_quote_cents, 0, "#135 row2 reclose {bm:?}");
            assert_eq!(r_closed.summary.unallocated_overpayment_cents, 0);
            assert!(r_closed.highlights.is_paid_in_full, "#135 row2 reclose {bm:?}");
            assert_certified(&l, &format!("#135 row2 reclose {bm:?}"));
        }

        // 3. +$20.00 interestAdjustment on 04-01 after 03-01 payoff -> $20.00 owed, then re-closes cleanly
        {
            let mut l = mk_base("2026-03-01");
            l.interest_adjustments = vec![ServicingInterestAdjustment {
                id: "IA_POS".into(),
                effective_date: "2026-04-01".into(),
                amount_cents: 2000,
                ..Default::default()
            }];
            let q = evaluate_servicing_loan(&l).unwrap().summary.payoff_quote_cents;
            l.deposits.push(dep("p2", "2026-03-01", q));
            for &day in &["2026-04-16", "2026-05-01", "2026-11-01"] {
                l.snapshot_date = day.into();
                let r = evaluate_servicing_loan(&l).unwrap();
                assert_eq!(r.summary.payoff_quote_cents, 2000, "#135 row3 {bm:?} {day}");
                assert!(!r.highlights.is_paid_in_full, "#135 row3 {bm:?} {day}");
                assert_certified(&l, &format!("#135 row3 {bm:?} {day}"));
                assert_open_bills_close(&l, &format!("#135 row3 close {bm:?} {day}"));
            }
            l.deposits.push(dep("p3", "2026-04-20", 2000));
            l.snapshot_date = "2026-05-01".into();
            let r_closed = evaluate_servicing_loan(&l).unwrap();
            assert_eq!(r_closed.summary.payoff_quote_cents, 0, "#135 row3 reclose {bm:?}");
            assert!(r_closed.highlights.is_paid_in_full);
            assert_certified(&l, &format!("#135 row3 reclose {bm:?}"));
        }

        // 3b. -$20.00 interestAdjustment after 03-01 payoff -> stays $0.00, emits POST_PAYOFF_INTEREST_CREDIT warning
        {
            let mut l = mk_base("2026-03-01");
            l.interest_adjustments = vec![ServicingInterestAdjustment {
                id: "IA_NEG".into(),
                effective_date: "2026-04-01".into(),
                amount_cents: -2000,
                ..Default::default()
            }];
            let q = evaluate_servicing_loan(&l).unwrap().summary.payoff_quote_cents;
            l.deposits.push(dep("p2", "2026-03-01", q));
            l.snapshot_date = "2026-04-30".into();
            let r = evaluate_servicing_loan(&l).unwrap();
            assert_eq!(r.summary.payoff_quote_cents, 0, "#135 row3b {bm:?}");
            assert_eq!(r.summary.unallocated_overpayment_cents, 0, "#135 row3b {bm:?}");
            assert!(r.highlights.is_paid_in_full);
            assert!(
                r.warnings.iter().any(|w| w.code == "POST_PAYOFF_INTEREST_CREDIT"),
                "#135 row3b {bm:?}: expected POST_PAYOFF_INTEREST_CREDIT warning, got {:?}",
                r.warnings
            );
            assert_certified(&l, &format!("#135 row3b {bm:?}"));
        }

        // 4. +$500.00 advance on 04-01 after 03-01 payoff -> $502.50 / $505.00 / $535.00
        {
            let mut l = mk_base("2026-03-01");
            l.balance_modifications = vec![ServicingBalanceMod {
                id: "B".into(),
                effective_date: "2026-04-01".into(),
                amount_cents: 50_000,
                ..Default::default()
            }];
            let q = evaluate_servicing_loan(&l).unwrap().summary.payoff_quote_cents;
            l.deposits.push(dep("p2", "2026-03-01", q));
            for &(day, expected_po) in &[
                ("2026-04-16", 50_250i64),
                ("2026-05-01", 50_500i64),
                ("2026-11-01", 53_500i64),
            ] {
                l.snapshot_date = day.into();
                let r = evaluate_servicing_loan(&l).unwrap();
                assert_eq!(
                    r.summary.payoff_quote_cents, expected_po,
                    "#135 row4 {bm:?} {day}: got {}, expected {}",
                    r.summary.payoff_quote_cents, expected_po
                );
                assert!(!r.highlights.is_paid_in_full, "#135 row4 {bm:?} {day}");
                assert_certified(&l, &format!("#135 row4 {bm:?} {day}"));
                assert_open_bills_close(&l, &format!("#135 row4 close {bm:?} {day}"));
            }
            // Re-close by paying $505.00 on 05-01
            l.deposits.push(dep("p3", "2026-05-01", 50_500));
            l.snapshot_date = "2026-06-01".into();
            let r_closed = evaluate_servicing_loan(&l).unwrap();
            assert_eq!(r_closed.summary.payoff_quote_cents, 0, "#135 row4 reclose {bm:?}");
            assert!(r_closed.highlights.is_paid_in_full);
            assert_certified(&l, &format!("#135 row4 reclose {bm:?}"));
        }
    }
}

#[test]
fn issue_135_pre_bill_days_payoff_exact_all_models() {
    for &bm in &ALL_MODELS {
        for &fees_on_top in &[false, true] {
            for &day in &["2026-02-10", "2026-02-20", "2026-03-01"] {
                let mut l = base_loan(bm, day);
                l.pre_bill_days = 15;
                l.fees_count_toward_delinquency = fees_on_top;
                l.per_term_fees = per_term_fees_all(12, 2500);
                let feb = dep("p1", "2026-02-01", 88849);
                l.deposits = vec![feb];
                let quote = evaluate_servicing_loan(&l).unwrap().summary.payoff_quote_cents;
                l.deposits.push(dep("p2", day, quote));
                let after = evaluate_servicing_loan(&l).unwrap();
                assert_eq!(
                    after.summary.payoff_quote_cents, 0,
                    "#135 preBillDays {bm:?} on_top={fees_on_top} {day}: quote={quote}, left={}",
                    after.summary.payoff_quote_cents
                );
                assert_eq!(after.summary.unallocated_overpayment_cents, 0);
                assert!(after.highlights.is_paid_in_full);
                assert_certified(&l, &format!("#135 preBillDays {bm:?} on_top={fees_on_top} {day}"));
            }
        }
    }
}

#[test]
fn issue_135_random_post_payoff_and_pre_bill_sweeps() {
    let mut rng = Rng::new(0x135_2026);
    // 60 loans × 4 post-payoff scenarios × 3 models = 720 cases
    for i in 0..60 {
        let principal = rng.range_i64(200_000, 3_000_000);
        let rate_bps = rng.range_i64(300, 2400);
        let term = rng.range_u32(6, 24);
        let po_month = rng.range_u32(2, (term / 2).max(2)) as i32;
        let po_day = rng.range_u32(1, 28) as u8;
        let po_date = month_iso(2026, 1, po_month, po_day);
        let adv_date = month_iso(2026, 1, po_month + 1, 5);
        let snap_date = month_iso(2026, 1, po_month + 3, 1);
        let fee_c = rng.range_i64(500, 5000);
        let int_c = rng.range_i64(500, 5000);
        let adv_c = rng.range_i64(10_000, 100_000);

        for &bm in &ALL_MODELS {
            let mut l = base_loan(bm, &po_date);
            l.principal_cents = principal;
            l.annual_rate_bps = rate_bps;
            l.annual_rate_pct = Some(rate_bps as f64 / 100.0);
            l.term_months = term;
            l.deposits = vec![dep("p1", &month_iso(2026, 1, 1, 1), principal / term as i64)];
            let q = evaluate_servicing_loan(&l).unwrap().summary.payoff_quote_cents;
            l.deposits.push(dep("po", &po_date, q));

            // Scenario 1: per-term fees
            let mut s1 = l.clone();
            s1.per_term_fees = per_term_fees_all(term, fee_c);
            s1.deposits.pop();
            let q1 = evaluate_servicing_loan(&s1).unwrap().summary.payoff_quote_cents;
            s1.deposits.push(dep("po", &po_date, q1));
            s1.snapshot_date = snap_date.clone();
            let r1 = evaluate_servicing_loan(&s1).unwrap();
            assert_eq!(r1.summary.payoff_quote_cents, 0, "#135 sweep[{i}] s1 {bm:?}");
            assert!(r1.highlights.is_paid_in_full, "#135 sweep[{i}] s1 {bm:?}");

            // Scenario 2: dated fee
            let mut s2 = l.clone();
            s2.fees = vec![ServicingDatedFee {
                id: "F".into(),
                effective_date: adv_date.clone(),
                amount_cents: fee_c,
                kind: DatedFeeKind::Other,
                ..Default::default()
            }];
            s2.snapshot_date = snap_date.clone();
            let r2 = evaluate_servicing_loan(&s2).unwrap();
            assert_eq!(r2.summary.payoff_quote_cents, fee_c, "#135 sweep[{i}] s2 {bm:?}");
            assert!(!r2.highlights.is_paid_in_full);
            assert_certified(&s2, &format!("#135 sweep[{i}] s2 {bm:?}"));

            // Scenario 3: positive interestAdjustment
            let mut s3 = l.clone();
            s3.interest_adjustments = vec![ServicingInterestAdjustment {
                id: "IA".into(),
                effective_date: adv_date.clone(),
                amount_cents: int_c,
                ..Default::default()
            }];
            s3.snapshot_date = snap_date.clone();
            let r3 = evaluate_servicing_loan(&s3).unwrap();
            assert_eq!(r3.summary.payoff_quote_cents, int_c, "#135 sweep[{i}] s3 {bm:?}");
            assert!(!r3.highlights.is_paid_in_full);
            assert_certified(&s3, &format!("#135 sweep[{i}] s3 {bm:?}"));

            // Scenario 4: post-payoff advance reopens cleanly (default WHOLE and BY_DAYS == DSI exact)
            let mut s4_whole = l.clone();
            s4_whole.balance_modifications = vec![ServicingBalanceMod {
                id: "ADV".into(),
                effective_date: adv_date.clone(),
                amount_cents: adv_c,
                ..Default::default()
            }];
            s4_whole.snapshot_date = snap_date.clone();
            let r4_whole = evaluate_servicing_loan(&s4_whole).unwrap();
            assert!(r4_whole.summary.payoff_quote_cents > adv_c, "#135 sweep[{i}] s4 whole {bm:?}");
            assert!(!r4_whole.highlights.is_paid_in_full);
            assert_certified(&s4_whole, &format!("#135 sweep[{i}] s4 whole {bm:?}"));

            let mut s4 = s4_whole.clone();
            s4.partial_months = if bm == BillingModel::MonthlyOnBalance { PartialMonthRule::ByDays } else { PartialMonthRule::Whole };
            let r4 = evaluate_servicing_loan(&s4).unwrap();
            let mut dsi_ref = s4.clone();
            dsi_ref.billing_model = BillingModel::DailySimpleInterest;
            dsi_ref.partial_months = PartialMonthRule::Whole;
            dsi_ref.deposits = vec![dep("p1", &month_iso(2026, 1, 1, 1), principal / term as i64)];
            dsi_ref.snapshot_date = po_date.clone();
            let dsi_q = evaluate_servicing_loan(&dsi_ref).unwrap().summary.payoff_quote_cents;
            dsi_ref.deposits.push(dep("po", &po_date, dsi_q));
            dsi_ref.snapshot_date = snap_date.clone();
            let r_ref = evaluate_servicing_loan(&dsi_ref).unwrap();
            if bm == BillingModel::MonthlyOnBalance {
                let diff = (r4.summary.payoff_quote_cents - r_ref.summary.payoff_quote_cents).abs();
                assert!(
                    diff <= 2,
                    "#135 sweep[{i}] s4 by_days {bm:?}: got {}, ref {} (diff={diff}¢)",
                    r4.summary.payoff_quote_cents,
                    r_ref.summary.payoff_quote_cents
                );
            } else {
                assert_eq!(
                    r4.summary.payoff_quote_cents, r_ref.summary.payoff_quote_cents,
                    "#135 sweep[{i}] s4 by_days {bm:?}"
                );
            }
            assert_certified(&s4, &format!("#135 sweep[{i}] s4 by_days {bm:?}"));
        }
    }

    // 200 random preBillDays + fees + missed bills payoff-today sweep
    for i in 0..200 {
        let bm = ALL_MODELS[i % 3];
        let term = rng.range_u32(6, 24);
        let principal = rng.range_i64(200_000, 2_000_000);
        let rate_bps = rng.range_i64(200, 2000);
        let pre_bill = rng.range_u32(1, 20);
        let fee_c = rng.range_i64(500, 3000);
        let snap_m = rng.range_u32(2, term - 1) as i32;
        let snap_d = rng.range_u32(1, 28) as u8;
        let snap = month_iso(2026, 1, snap_m, snap_d);
        let mut l = base_loan(bm, &snap);
        l.principal_cents = principal;
        l.annual_rate_bps = rate_bps;
        l.annual_rate_pct = Some(rate_bps as f64 / 100.0);
        l.term_months = term;
        l.pre_bill_days = pre_bill;
        l.fees_count_toward_delinquency = rng.chance(1, 2);
        l.per_term_fees = per_term_fees_all(term, fee_c);
        if snap_m >= 2 && rng.chance(1, 2) {
            l.deposits.push(dep("p1", &month_iso(2026, 1, 1, 1), principal / term as i64));
        }
        let q = evaluate_servicing_loan(&l).unwrap().summary.payoff_quote_cents;
        if q > 0 {
            l.deposits.push(dep("payoff", &snap, q));
            let after = evaluate_servicing_loan(&l).unwrap();
            assert_eq!(
                after.summary.payoff_quote_cents, 0,
                "#135 preBill sweep[{i}] {bm:?} on_top={} preBill={pre_bill} snap={snap}",
                l.fees_count_toward_delinquency
            );
            assert!(
                after.highlights.is_paid_in_full,
                "#135 preBill sweep[{i}] {bm:?} not paid in full"
            );
        }
    }
}

// =========================================================================
// ISSUE #136: Mid-month balance mods, forgive, paid-ahead, MOB BY_DAYS
// =========================================================================

#[test]
fn issue_136_exact_six_row_table() {
    let paid = vec![
        dep("p0", "2026-02-01", 88849),
        dep("p1", "2026-03-01", 88849),
        dep("p2", "2026-04-01", 88849),
    ];

    struct Case {
        name: &'static str,
        bm: BillingModel,
        snap: &'static str,
        exp_may_int: i64,
        exp_payoff: i64,
        bm_mods: Vec<ServicingBalanceMod>,
        rates: Vec<ServicingRateOverride>,
        changes: Vec<ServicingChange>,
        extra: Option<(&'static str, i64)>,
    }

    let bal = |d: &str, amt: i64| ServicingBalanceMod {
        id: "B".into(),
        effective_date: d.into(),
        amount_cents: amt,
        ..Default::default()
    };
    let rate = |d: &str| ServicingRateOverride {
        effective_date: d.into(),
        annual_rate_bps: 600,
        annual_rate_pct: Some(6.0),
        ..Default::default()
    };

    let cases = vec![
        Case {
            name: "adv + 6% both 04-16",
            bm: BillingModel::Amortized,
            snap: "2026-05-01",
            exp_may_int: 6958,
            exp_payoff: 1_268_038,
            bm_mods: vec![bal("2026-04-16", 500_000)],
            rates: vec![rate("2026-04-16")],
            changes: vec![],
            extra: None,
        },
        Case {
            name: "adv 04-11 + 6% 04-21",
            bm: BillingModel::Amortized,
            snap: "2026-05-01",
            exp_may_int: 8843,
            exp_payoff: 1_269_923,
            bm_mods: vec![bal("2026-04-11", 500_000)],
            rates: vec![rate("2026-04-21")],
            changes: vec![],
            extra: None,
        },
        Case {
            name: "red + 6% both 04-16",
            bm: BillingModel::Amortized,
            snap: "2026-05-01",
            exp_may_int: 4958,
            exp_payoff: 466_038,
            bm_mods: vec![bal("2026-04-16", -300_000)],
            rates: vec![rate("2026-04-16")],
            changes: vec![],
            extra: None,
        },
        Case {
            name: "extra prin + 6% both 04-16",
            bm: BillingModel::Amortized,
            snap: "2026-05-01",
            exp_may_int: 5208,
            exp_payoff: 566_288,
            bm_mods: vec![],
            rates: vec![rate("2026-04-16")],
            changes: vec![],
            extra: Some(("2026-04-16", 200_000)),
        },
        Case {
            name: "forgive 2000 prin 04-11",
            bm: BillingModel::Amortized,
            snap: "2026-05-01",
            exp_may_int: 6278,
            exp_payoff: 567_358,
            bm_mods: vec![],
            rates: vec![],
            changes: vec![ServicingChange::Forgive {
                id: "F".into(),
                effective_date: "2026-04-11".into(),
                entered_date: None,
                principal_cents: 200_000,
                interest_cents: 0,
                fees_cents: 0,
                forgive_remaining: false,
                reason: String::new(),
            }],
            extra: None,
        },
        Case {
            name: "adv 04-11 payoff 04-30 AMORTIZED",
            bm: BillingModel::Amortized,
            snap: "2026-04-30",
            exp_may_int: 10944,
            exp_payoff: 1_271_604,
            bm_mods: vec![bal("2026-04-11", 500_000)],
            rates: vec![],
            changes: vec![],
            extra: None,
        },
        Case {
            name: "adv 04-11 MOB BY_DAYS",
            bm: BillingModel::MonthlyOnBalance,
            snap: "2026-04-30",
            exp_may_int: 10944,
            exp_payoff: 1_271_604,
            bm_mods: vec![bal("2026-04-11", 500_000)],
            rates: vec![],
            changes: vec![],
            extra: None,
        },
    ];

    for c in cases {
        let mut l = base_loan(c.bm, c.snap);
        l.partial_months = if c.bm == BillingModel::MonthlyOnBalance { PartialMonthRule::ByDays } else { PartialMonthRule::Whole };
        l.deposits = paid.clone();
        if let Some((ed, amt)) = c.extra {
            l.deposits.push(dep_prin("x", ed, amt));
        }
        l.balance_modifications = c.bm_mods;
        l.rate_overrides = c.rates;
        l.changes = c.changes;
        let r = evaluate_servicing_loan(&l).unwrap();
        assert_eq!(
            r.bills[3].scheduled_interest_cents, c.exp_may_int,
            "#136 {}: May interest got {}, expected {}",
            c.name, r.bills[3].scheduled_interest_cents, c.exp_may_int
        );
        assert_eq!(
            r.summary.payoff_quote_cents, c.exp_payoff,
            "#136 {}: payoff got {}, expected {}",
            c.name, r.summary.payoff_quote_cents, c.exp_payoff
        );
        assert_certified(&l, &format!("#136 {}", c.name));
    }
}

#[test]
fn issue_136_samemonth_pairwise_matrix_and_set_aside_extra() {
    let paid = vec![
        dep("p0", "2026-02-01", 88849),
        dep("p1", "2026-03-01", 88849),
        dep("p2", "2026-04-01", 88849),
    ];

    let apply_kind = |l: &mut ServicingLoanInput, kind: &str, day: &str| match kind {
        "advance" => l.balance_modifications.push(ServicingBalanceMod {
            id: format!("ba{day}"),
            effective_date: day.into(),
            amount_cents: 500_000,
            ..Default::default()
        }),
        "reduction" => l.balance_modifications.push(ServicingBalanceMod {
            id: format!("br{day}"),
            effective_date: day.into(),
            amount_cents: -300_000,
            ..Default::default()
        }),
        "extra" => l.deposits.push(dep_prin(&format!("x{day}"), day, 200_000)),
        "forgive" => l.changes.push(ServicingChange::Forgive {
            id: format!("f{day}"),
            effective_date: day.into(),
            entered_date: None,
            principal_cents: 200_000,
            interest_cents: 0,
            fees_cents: 0,
            forgive_remaining: false,
            reason: String::new(),
        }),
        "setAside" => l.changes.push(ServicingChange::SetAside {
            id: format!("sa{day}"),
            effective_date: day.into(),
            entered_date: None,
            principal_cents: 200_000,
            interest_cents: 0,
            due_on: SetAsideDueOn::LastBill,
            reason: String::new(),
        }),
        "rate" => l.changes.push(ServicingChange::Rate {
            id: format!("r{day}"),
            effective_date: day.into(),
            entered_date: None,
            annual_rate_bps: 600,
            annual_rate_pct: Some(6.0),
            until: None,
            payment: RateChangePaymentRule::Recalculate,
            first_due_date: None,
            ignore_floor: false,
            ignore_cap: false,
        }),
        "rateKeep" => l.changes.push(ServicingChange::Rate {
            id: format!("rk{day}"),
            effective_date: day.into(),
            entered_date: None,
            annual_rate_bps: 600,
            annual_rate_pct: Some(6.0),
            until: None,
            payment: RateChangePaymentRule::Keep,
            first_due_date: None,
            ignore_floor: false,
            ignore_cap: false,
        }),
        "rateOverride" => l.rate_overrides.push(ServicingRateOverride {
            effective_date: day.into(),
            annual_rate_bps: 600,
            annual_rate_pct: Some(6.0),
            ..Default::default()
        }),
        "term" => l.changes.push(ServicingChange::Term {
            id: format!("t{day}"),
            effective_date: day.into(),
            entered_date: None,
            add_payments: 6,
            payment: TermChangePaymentRule::Recalculate,
            first_due_date: None,
        }),
        "payment" => l.changes.push(ServicingChange::Payment {
            id: format!("p{day}"),
            effective_date: day.into(),
            entered_date: None,
            first_due_date: "2026-05-01".into(),
            last_due_date: None,
            payment_cents: 70_000,
        }),
        _ => unreachable!(),
    };

    let kinds = [
        "advance",
        "reduction",
        "extra",
        "forgive",
        "setAside",
        "rate",
        "rateKeep",
        "rateOverride",
        "term",
        "payment",
    ];
    let days = ["2026-04-11", "2026-04-16", "2026-04-21"];

    for &bm in &[BillingModel::MonthlyOnBalance, BillingModel::Amortized] {
        for &a in &kinds {
            for &b in &kinds {
                for &(da, db) in &[("2026-04-11", "2026-04-21"), ("2026-04-16", "2026-04-16")] {
                    if da == db && a >= b {
                        continue;
                    }
                    let mut l = base_loan(bm, "2026-05-01");
                    l.partial_months = if bm == BillingModel::MonthlyOnBalance { PartialMonthRule::ByDays } else { PartialMonthRule::Whole };
                    l.deposits = paid.clone();
                    apply_kind(&mut l, a, da);
                    apply_kind(&mut l, b, db);
                    l.deposits.sort_by(|x, y| x.effective_date.cmp(&y.effective_date));

                    let mut dsi = l.clone();
                    dsi.billing_model = BillingModel::DailySimpleInterest;
                    dsi.partial_months = PartialMonthRule::Whole;

                    let r = evaluate_servicing_loan(&l).unwrap();
                    let r_dsi = evaluate_servicing_loan(&dsi).unwrap();

                    // Every pair MUST certify (including SET_ASIDE + extra principal!).
                    assert_certified(&l, &format!("#136 samemonth {bm:?} {a}@{da} + {b}@{db}"));

                    // Skip AMORTIZED extra-principal-without-rebuild difference vs DSI.
                    let involves_extra = a == "extra" || b == "extra";
                    if !(bm == BillingModel::Amortized && involves_extra) {
                        let d_int = (r.bills[3].scheduled_interest_cents - r_dsi.bills[3].scheduled_interest_cents).abs();
                        let d_po = (r.summary.payoff_quote_cents - r_dsi.summary.payoff_quote_cents).abs();
                        assert!(
                            d_int <= 3 && d_po <= 3,
                            "#136 samemonth {bm:?} {a}@{da} + {b}@{db}: Δint={d_int}¢, Δpo={d_po}¢ (got int={} po={}, dsi int={} po={})",
                            r.bills[3].scheduled_interest_cents,
                            r.summary.payoff_quote_cents,
                            r_dsi.bills[3].scheduled_interest_cents,
                            r_dsi.summary.payoff_quote_cents
                        );
                    }
                }
            }
        }
        // Single actions certify cleanly
        for &a in &kinds {
            for &d in &days {
                let mut l = base_loan(bm, "2026-05-01");
                l.partial_months = if bm == BillingModel::MonthlyOnBalance { PartialMonthRule::ByDays } else { PartialMonthRule::Whole };
                l.deposits = paid.clone();
                apply_kind(&mut l, a, d);
                l.deposits.sort_by(|x, y| x.effective_date.cmp(&y.effective_date));
                assert_certified(&l, &format!("#136 single {bm:?} {a}@{d}"));
            }
        }
    }
}

#[test]
fn issue_136_random_midmonth_sweep() {
    let mut rng = Rng::new(0x136_2026);
    for i in 0..60 {
        let principal = rng.range_i64(400_000, 3_000_000);
        let rate_bps = rng.range_i64(400, 1800);
        let new_bps = rng.range_i64(200, 1800);
        let term = rng.range_u32(12, 36);
        let d_mod = month_iso(2026, 1, 3, rng.range_u32(2, 27) as u8);
        let d_rate = month_iso(2026, 1, 3, rng.range_u32(2, 27) as u8);
        let snap = if rng.chance(1, 2) {
            "2026-04-20".to_string()
        } else {
            "2026-05-01".to_string()
        };
        let mod_amt = if rng.chance(1, 2) {
            rng.range_i64(10_000, 300_000)
        } else {
            -rng.range_i64(10_000, (principal / 4).min(300_000))
        };
        for &bm in &[BillingModel::MonthlyOnBalance, BillingModel::Amortized] {
            let mut l = base_loan(bm, &snap);
            l.principal_cents = principal;
            l.annual_rate_bps = rate_bps;
            l.annual_rate_pct = Some(rate_bps as f64 / 100.0);
            l.term_months = term;
            l.partial_months = if bm == BillingModel::MonthlyOnBalance { PartialMonthRule::ByDays } else { PartialMonthRule::Whole };
            let pmt = evaluate_servicing_loan(&l).unwrap().summary.regular_payment_cents;
            l.deposits = vec![
                dep("p1", "2026-02-01", pmt),
                dep("p2", "2026-03-01", pmt),
                dep("p3", "2026-04-01", pmt),
            ];
            l.balance_modifications.push(ServicingBalanceMod {
                id: "B".into(),
                effective_date: d_mod.clone(),
                amount_cents: mod_amt,
                ..Default::default()
            });
            if rng.chance(1, 2) {
                l.rate_overrides.push(ServicingRateOverride {
                    effective_date: d_rate.clone(),
                    annual_rate_bps: new_bps,
                    annual_rate_pct: Some(new_bps as f64 / 100.0),
                    ..Default::default()
                });
            }
            let r = evaluate_servicing_loan(&l).unwrap();
            let mut dsi = l.clone();
            dsi.billing_model = BillingModel::DailySimpleInterest;
            dsi.partial_months = PartialMonthRule::Whole;
            let r_dsi = evaluate_servicing_loan(&dsi).unwrap();
            assert!(
                (r.summary.payoff_quote_cents - r_dsi.summary.payoff_quote_cents).abs() <= 3,
                "#136 sweep[{i}] {bm:?}: po={} vs dsi={}",
                r.summary.payoff_quote_cents,
                r_dsi.summary.payoff_quote_cents
            );
            assert_certified(&l, &format!("#136 sweep[{i}] {bm:?}"));
        }
    }
}

// =========================================================================
// ISSUE #138: Open-bills closure A–I, fees-vs-interest, customWaterfall cert
// =========================================================================

#[test]
fn issue_138_exact_nine_row_table_all_models() {
    let paid3 = vec![
        dep("p1", "2026-02-01", 88849),
        dep("p2", "2026-03-01", 88849),
        dep("p3", "2026-04-01", 88849),
    ];

    for &bm in &ALL_MODELS {
        // Row A: $25 fee in every bill, on top
        {
            let mut l = base_loan(bm, "2026-01-01");
            l.per_term_fees = per_term_fees_all(12, 2500);
            l.fees_count_toward_delinquency = true;
            let (last_td, _, _) = assert_open_bills_close(&l, &format!("#138 A {bm:?}"));
            assert_eq!(last_td, 91_347, "#138 A {bm:?} last bill");
            assert_certified(&l, &format!("#138 A {bm:?}"));
        }

        // Row B: $25 fee in every bill, inside (default) -> $1,205.53, NO hidden_future_fee skip, exact interest!
        {
            let mut l = base_loan(bm, "2026-01-01");
            l.per_term_fees = per_term_fees_all(12, 2500);
            let (last_td, _, _) = assert_open_bills_close(&l, &format!("#138 B {bm:?}"));
            let exp_last_b = if bm == BillingModel::Amortized { 118_847 } else { 120_553 };
            assert_eq!(last_td, exp_last_b, "#138 B {bm:?} last bill");
            let cert = certify_servicing_loan(&l).unwrap();
            assert_eq!(cert.status, "CERTIFIED", "#138 B {bm:?} cert failed: {:?}", cert.invariants);
            assert!(
                !cert.skipped_checks.iter().any(|s| s.contains("hidden_future_fee")),
                "#138 B {bm:?}: unexpected hidden_future_fee skip: {:?}",
                cert.skipped_checks
            );
            let r = evaluate_servicing_loan(&l).unwrap();
            if bm == BillingModel::Amortized {
                assert_eq!(r.summary.total_scheduled_interest_cents, 66_186, "#138 B AMORTIZED totalScheduledInterestCents");
                // Also verify on final due date (2027-01-01) with 11 payments made
                let mut l_end = l.clone();
                l_end.snapshot_date = "2027-01-01".into();
                l_end.deposits = (1..=11)
                    .map(|m| dep(&format!("p{m}"), &month_iso(2026, 1, m, 1), 88849))
                    .collect();
                let r_end = evaluate_servicing_loan(&l_end).unwrap();
                assert_eq!(r_end.summary.total_scheduled_interest_cents, 66_186);
                assert_eq!(r_end.bills[11].scheduled_interest_cents, 880);
                assert_certified(&l_end, "#138 B AMORTIZED on final due date");
            } else {
                // Verify on final due date (2027-01-01) with 11 payments made -> $678.92
                let mut l_end = l.clone();
                l_end.snapshot_date = "2027-01-01".into();
                l_end.deposits = (1..=11)
                    .map(|m| dep(&format!("p{m}"), &month_iso(2026, 1, m, 1), 88849))
                    .collect();
                let r_end = evaluate_servicing_loan(&l_end).unwrap();
                assert_eq!(r_end.summary.total_scheduled_interest_cents, 67_892, "#138 B {bm:?} on final due date");
                assert_certified(&l_end, &format!("#138 B {bm:?} on final due date"));
            }
        }

        // Row C: customWaterfall PRINCIPAL, INTEREST, FEES -> MUST close AND CERTIFY across ALL 3 models!
        {
            let mut l = base_loan(bm, "2026-04-01");
            l.deposits = paid3.clone();
            l.allocation_strategy = AllocationStrategy::CustomOrder;
            l.custom_waterfall = vec!["PRINCIPAL".into(), "INTEREST".into(), "FEES".into()];
            let (last_td, _, _) = assert_open_bills_close(&l, &format!("#138 C {bm:?}"));
            if bm != BillingModel::Amortized {
                assert_eq!(last_td, 84_023, "#138 C {bm:?} last bill");
                let r = evaluate_servicing_loan(&l).unwrap();
                assert_eq!(r.bills[0].paid_interest_cents, 0, "#138 C {bm:?} bill 1 paid_interest");
                assert_eq!(r.bills[0].paid_principal_cents, 88_849, "#138 C {bm:?} bill 1 paid_principal");
            }
            assert_certified(&l, &format!("#138 C {bm:?}"));
        }

        // Row D: 5 bills missed, $4,500 in bill 7, skip 9, on 06-15
        {
            let mut l = base_loan(bm, "2026-06-15");
            l.payment_overrides = vec![ServicingPaymentOverride {
                period: 7,
                payment_cents: 450_000,
                reason: String::new(),
                ..Default::default()
            }];
            l.skipped_periods = vec![9];
            let (last_td, _, _) = assert_open_bills_close(&l, &format!("#138 D {bm:?}"));
            if bm == BillingModel::DailySimpleInterest {
                assert_eq!(last_td, 80_878, "#138 D DSI last bill");
            } else if bm == BillingModel::MonthlyOnBalance {
                assert_eq!(last_td, 78_976, "#138 D MOB last bill");
            }
            assert_certified(&l, &format!("#138 D {bm:?}"));
        }

        // Row E: $100 interest forgiven on 04-16
        {
            let mut l = base_loan(bm, "2026-04-16");
            l.deposits = paid3.clone();
            l.changes = vec![ServicingChange::Forgive {
                id: "F".into(),
                effective_date: "2026-04-16".into(),
                entered_date: None,
                principal_cents: 0,
                interest_cents: 10_000,
                fees_cents: 0,
                forgive_remaining: false,
                reason: String::new(),
            }];
            let (last_td, _, _) = assert_open_bills_close(&l, &format!("#138 E {bm:?}"));
            if bm != BillingModel::Amortized {
                assert_eq!(last_td, 78_043, "#138 E {bm:?} last bill");
            }
            assert_certified(&l, &format!("#138 E {bm:?}"));
        }

        // Row F: $2,000 set aside on 04-16
        {
            let mut l = base_loan(bm, "2026-04-16");
            l.deposits = paid3.clone();
            l.changes = vec![ServicingChange::SetAside {
                id: "S".into(),
                effective_date: "2026-04-16".into(),
                entered_date: None,
                principal_cents: 200_000,
                interest_cents: 0,
                due_on: SetAsideDueOn::LastBill,
                reason: String::new(),
            }];
            let (last_td, _, _) = assert_open_bills_close(&l, &format!("#138 F {bm:?}"));
            if bm == BillingModel::MonthlyOnBalance {
                assert_eq!(last_td, 72_849, "#138 F MOB last bill");
            }
            assert_certified(&l, &format!("#138 F {bm:?}"));
        }

        // Row G: $25 fee in bill 1, 18% from 04-01, printed on 02-01
        {
            let mut l = base_loan(bm, "2026-02-01");
            l.per_term_fees = vec![ServicingFeeItem {
                period: 1,
                fee_cents: 2500,
                label: "Service".into(),
                ..Default::default()
            }];
            l.rate_overrides = vec![ServicingRateOverride {
                effective_date: "2026-04-01".into(),
                annual_rate_bps: 1800,
                annual_rate_pct: Some(18.0),
                ..Default::default()
            }];
            let (last_td, _, _) = assert_open_bills_close(&l, &format!("#138 G {bm:?}"));
            if bm == BillingModel::Amortized {
                assert_eq!(last_td, 91_329, "#138 G AMORTIZED last bill");
            }
            assert_certified(&l, &format!("#138 G {bm:?}"));
        }

        // Row H: THIRTY_360_US, printed on 01-31
        {
            let mut l = base_loan(bm, "2026-01-31");
            l.convention = DayCountConvention::Thirty360Us;
            let (last_td, _, _) = assert_open_bills_close(&l, &format!("#138 H {bm:?}"));
            if bm == BillingModel::DailySimpleInterest {
                assert_eq!(last_td, 88_847, "#138 H DSI last bill");
            }
            assert_certified(&l, &format!("#138 H {bm:?}"));
        }

        // Row I: Weekly from 01-31, 26 payments
        {
            let mut l = base_loan(bm, "2026-01-31");
            l.start_date = "2026-01-31".into();
            l.payment_frequency = PaymentFrequency::Weekly;
            l.term_months = 26;
            let (last_td, _, _) = assert_open_bills_close(&l, &format!("#138 I {bm:?}"));
            if bm == BillingModel::DailySimpleInterest {
                assert_eq!(last_td, 39_693, "#138 I DSI last bill");
            }
            assert_certified(&l, &format!("#138 I {bm:?}"));
        }
    }
}

#[test]
fn issue_138_random_open_bills_closure_sweep() {
    let mut rng = Rng::new(0x138_2026);
    let waterfalls: [&[&str]; 6] = [
        &["FEES", "INTEREST", "PRINCIPAL"],
        &["FEES", "PRINCIPAL", "INTEREST"],
        &["INTEREST", "FEES", "PRINCIPAL"],
        &["INTEREST", "PRINCIPAL", "FEES"],
        &["PRINCIPAL", "FEES", "INTEREST"],
        &["PRINCIPAL", "INTEREST", "FEES"],
    ];
    let convs = [
        DayCountConvention::Thirty360,
        DayCountConvention::Thirty360Us,
        DayCountConvention::Actual365,
        DayCountConvention::Actual360,
        DayCountConvention::ActualActual,
    ];
    let freqs = [
        PaymentFrequency::Monthly,
        PaymentFrequency::BiWeekly,
        PaymentFrequency::Weekly,
        PaymentFrequency::SemiMonthly,
    ];

    for i in 0..300 {
        let bm = ALL_MODELS[i % 3];
        let freq = freqs[rng.range_u32(0, freqs.len() as u32 - 1) as usize];
        let conv = convs[rng.range_u32(0, convs.len() as u32 - 1) as usize];
        let term = if freq == PaymentFrequency::Monthly {
            rng.range_u32(10, 24)
        } else {
            rng.range_u32(12, 28)
        };
        let principal = rng.range_i64(250_000, 2_000_000);
        let rate_bps = rng.range_i64(300, 2200);
        let start_d = rng.range_u32(1, 31) as u8;
        let start_m = rng.range_u32(1, 12) as u8;
        let start_iso = month_iso(2026, start_m, 0, start_d);
        let start_ymd = Ymd::parse(&start_iso).unwrap();
        let snap_offset = rng.range_i64(1, 120);
        let snap_iso = start_ymd.add_days(snap_offset).to_iso();

        let mut l = ServicingLoanInput {
            id: format!("R{i}"),
            name: format!("R{i}"),
            start_date: start_iso.clone(),
            snapshot_date: snap_iso.clone(),
            principal_cents: principal,
            annual_rate_bps: rate_bps,
            annual_rate_pct: Some(rate_bps as f64 / 100.0),
            term_months: term,
            billing_model: bm,
            payment_frequency: freq,
            convention: conv,
            rounding_mode: RoundingMode::RoundHalfUp,
            ..Default::default()
        };

        if rng.chance(2, 3) {
            l.per_term_fees = per_term_fees_all(term, rng.range_i64(500, 3000));
            l.fees_count_toward_delinquency = rng.chance(1, 2);
        }
        if rng.chance(1, 3) {
            l.pre_bill_days = rng.range_u32(1, 15);
        }
        if rng.chance(1, 2) {
            let wf = waterfalls[rng.range_u32(0, waterfalls.len() as u32 - 1) as usize];
            l.allocation_strategy = AllocationStrategy::CustomOrder;
            l.custom_waterfall = wf.iter().map(|s| (*s).to_string()).collect();
        }
        if rng.chance(1, 3) {
            l.fees.push(ServicingDatedFee {
                id: "DF".into(),
                effective_date: start_ymd.add_days(rng.range_i64(1, snap_offset.max(1))).to_iso(),
                amount_cents: rng.range_i64(500, 4000),
                kind: DatedFeeKind::Late,
                ..Default::default()
            });
        }
        if rng.chance(1, 4) && term >= 8 {
            l.skipped_periods.push(rng.range_u32(4, term - 1));
        }
        if rng.chance(1, 4) {
            l.rate_overrides.push(ServicingRateOverride {
                effective_date: start_ymd.add_days(rng.range_i64(15, 180)).to_iso(),
                annual_rate_bps: rng.range_i64(300, 2200),
                annual_rate_pct: None,
                ..Default::default()
            });
        }
        if rng.chance(1, 5) {
            l.changes.push(ServicingChange::Forgive {
                id: "FG".into(),
                effective_date: start_ymd.add_days(rng.range_i64(1, snap_offset.max(1))).to_iso(),
                entered_date: None,
                principal_cents: rng.range_i64(0, 10_000),
                interest_cents: rng.range_i64(0, 10_000),
                fees_cents: 0,
                forgive_remaining: false,
                reason: String::new(),
            });
        }
        if rng.chance(1, 5) {
            l.changes.push(ServicingChange::SetAside {
                id: "SA".into(),
                effective_date: start_ymd.add_days(rng.range_i64(1, snap_offset.max(1))).to_iso(),
                entered_date: None,
                principal_cents: rng.range_i64(10_000, 100_000),
                interest_cents: 0,
                due_on: SetAsideDueOn::LastBill,
                reason: String::new(),
            });
        }
        let base_rep = evaluate_servicing_loan(&l).unwrap();
        let pmt = base_rep.summary.regular_payment_cents;
        // Pay 0..=2 bills that are already due
        let due_bills: Vec<String> = base_rep
            .bills
            .iter()
            .filter(|b| b.due_date.as_str() <= snap_iso.as_str())
            .take(2)
            .map(|b| b.due_date.clone())
            .collect();
        for (bi, bd) in due_bills.iter().enumerate() {
            if rng.chance(2, 3) {
                l.deposits.push(dep(&format!("p{bi}"), bd, pmt));
            }
        }
        let rep = evaluate_servicing_loan(&l).unwrap();
        if rep.highlights.is_paid_in_full || rep.summary.payoff_quote_cents <= 0 {
            continue;
        }
        let open_count = rep.bills.iter().filter(|b| b.remaining_due_cents > 0).count();
        if open_count == 0 {
            continue;
        }
        let last_open_due = rep
            .bills
            .iter()
            .filter(|b| b.remaining_due_cents > 0)
            .map(|b| b.due_date.as_str())
            .max()
            .unwrap();
        if last_open_due < snap_iso.as_str() {
            continue;
        }
        let cert = certify_servicing_loan(&l).unwrap();
        assert!(
            !cert.skipped_checks.iter().any(|s| s.contains("hidden_future_fee")),
            "#138 random[{i}] unexpected hidden_future_fee skip"
        );
        assert_certified(&l, &format!("#138 random[{i}] {bm:?} {freq:?} {conv:?}"));
        assert_open_bills_close(&l, &format!("#138 random[{i}] {bm:?} {freq:?} {conv:?}"));
    }
}

#[test]
fn issue_138_amortized_forgive_credit_before_future_rate_override() {
    // Regression for R53: AMORTIZED WEEKLY ACTUAL_365 with FORGIVE interest credit ($8.74),
    // SET_ASIDE ($268.26), perTermFees ($22.09, feesCountTowardDelinquency=false), dated fee ($6.97),
    // skipped period 7, and a future rateOverride (8.32% on 2026-10-20 > snapshot 2026-08-17).
    // Before the LiveRecalcContext fix, the future rate recalculation ignored the unapplied
    // interest credit that shifts interest into extra principal prior to 2026-10-20, leaving
    // recalc_bal $8.74 too high and causing a 7¢ extra overpayment on open-bills closure replay.
    let mut l = ServicingLoanInput {
        id: "R53".into(),
        name: "R53".into(),
        start_date: "2026-07-19".into(),
        snapshot_date: "2026-08-17".into(),
        principal_cents: 1_489_687,
        annual_rate_bps: 2066,
        annual_rate_pct: Some(20.66),
        term_months: 20,
        billing_model: BillingModel::Amortized,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::Actual365,
        rounding_mode: RoundingMode::RoundHalfUp,
        payment_frequency: PaymentFrequency::Weekly,
        fees_count_toward_delinquency: false,
        pre_bill_days: 12,
        skipped_periods: vec![7],
        rate_overrides: vec![ServicingRateOverride {
            effective_date: "2026-10-20".into(),
            annual_rate_bps: 832,
            ..Default::default()
        }],
        per_term_fees: per_term_fees_all(20, 2209),
        fees: vec![ServicingDatedFee {
            id: "DF".into(),
            effective_date: "2026-07-29".into(),
            amount_cents: 697,
            kind: DatedFeeKind::Late,
            ..Default::default()
        }],
        changes: vec![
            ServicingChange::Forgive {
                id: "FG".into(),
                effective_date: "2026-08-16".into(),
                entered_date: None,
                principal_cents: 3470,
                interest_cents: 874,
                fees_cents: 0,
                forgive_remaining: false,
                reason: String::new(),
            },
            ServicingChange::SetAside {
                id: "SA".into(),
                effective_date: "2026-07-25".into(),
                entered_date: None,
                principal_cents: 26826,
                interest_cents: 0,
                due_on: SetAsideDueOn::LastBill,
                reason: String::new(),
            },
        ],
        deposits: vec![dep("p1", "2026-08-02", 77631)],
        ..Default::default()
    };
    assert_certified(&l, "#138 R53 forgive credit before future rateOverride");
    assert_open_bills_close(&l, "#138 R53 forgive credit before future rateOverride");

    // Also verify with an unpaid dated fee > 0 at snapshot and opening unpaid interest > 0
    l.fees.push(ServicingDatedFee {
        id: "DF2".into(),
        effective_date: "2026-08-15".into(),
        amount_cents: 1500,
        kind: DatedFeeKind::Late,
        ..Default::default()
    });
    assert_certified(&l, "#138 R53 + unpaid dated fee before future rateOverride");
    assert_open_bills_close(&l, "#138 R53 + unpaid dated fee before future rateOverride");
}
