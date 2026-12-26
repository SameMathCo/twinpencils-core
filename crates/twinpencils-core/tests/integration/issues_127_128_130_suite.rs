//! Comprehensive regression suite for GitHub Issues #127, #128, and #130.
//!
//! Includes:
//! - Exact issue reproduction tables across all 3 billing models
//! - Edge matrices (due-date, mid-month, missed bill, paid-ahead refund, per-term fees, combined #127+#128)
//! - Handover parity matrices (1, 2, 3 missed bills × 4 SKIP rules × 3 models)
//! - Deterministic randomized sweeps verifying exact conservation and CERTIFIED proof certificates

use twinpencils_core::calendar::DayCountConvention;
use twinpencils_core::date::days_in_month;
use twinpencils_core::formal_proofs::certify_servicing_loan;
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{
    evaluate_servicing_loan, AllocationStrategy, BillingModel, RateChangePaymentRule,
    ServicingChange, ServicingDeposit, ServicingFeeItem, ServicingLoanInput, SkipInterestRule,
};

const ALL_MODELS: [BillingModel; 3] = [
    BillingModel::DailySimpleInterest,
    BillingModel::MonthlyOnBalance,
    BillingModel::Amortized,
];

const ALL_SKIP_RULES: [SkipInterestRule; 4] = [
    SkipInterestRule::Waived,
    SkipInterestRule::AtEnd,
    SkipInterestRule::NextBill,
    SkipInterestRule::NextPayments,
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

    fn pick<'a, T>(&mut self, slice: &'a [T]) -> &'a T {
        &slice[(self.next_u64() as usize) % slice.len()]
    }
}

fn add_months_iso(y: i32, m: u8, d: u8, delta: i32) -> String {
    let total = y * 12 + (m as i32 - 1) + delta;
    let ny = total.div_euclid(12);
    let nm = (total.rem_euclid(12) + 1) as u8;
    let dim = days_in_month(ny, nm);
    format!("{:04}-{:02}-{:02}", ny, nm, d.min(dim))
}

fn base_loan(bm: BillingModel, term_months: u32, snap: &str) -> ServicingLoanInput {
    ServicingLoanInput {
        id: "T".into(),
        name: "T".into(),
        start_date: "2026-01-01".into(),
        snapshot_date: snap.into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1200,
        annual_rate_pct: Some(12.0),
        term_months,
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

fn assert_certified(input: &ServicingLoanInput, ctx: &str) {
    let cert = certify_servicing_loan(input)
        .unwrap_or_else(|e| panic!("{ctx}: certify_servicing_loan failed: {e}"));
    if cert.status != "CERTIFIED" {
        let failed: Vec<String> = cert
            .invariants
            .iter()
            .filter(|i| !i.passed)
            .map(|i| format!("{}: {}", i.id, i.detail))
            .collect();
        panic!("{ctx}: expected CERTIFIED, got {} ({:?})", cert.status, failed);
    }
}

fn asked_due(rep: &twinpencils_core::servicing::ServicingEvaluationReport, snap: &str) -> i64 {
    rep.bills
        .iter()
        .filter(|b| b.due_date.as_str() <= snap)
        .map(|b| b.remaining_due_cents)
        .sum()
}

fn pay_bills_to_close(
    base: &ServicingLoanInput,
    extra_deps: &[ServicingDeposit],
    start_month: i32,
    end_month: i32,
) -> (Vec<i64>, Vec<String>, i64, i64, i64) {
    let mut paid: Vec<ServicingDeposit> = Vec::new();
    let mut asked_list: Vec<i64> = Vec::new();
    let mut paid_dates: Vec<String> = Vec::new();
    let mut last_snap = add_months_iso(2026, 1, 1, end_month);

    for n in start_month..=end_month {
        let snap = add_months_iso(2026, 1, 1, n);
        last_snap = snap.clone();
        let mut loan = base.clone();
        loan.snapshot_date = snap.clone();
        let mut deps: Vec<ServicingDeposit> = paid.clone();
        for ed in extra_deps {
            if ed.effective_date.as_str() <= snap.as_str() {
                deps.push(ed.clone());
            }
        }
        loan.deposits = deps;
        let rep = evaluate_servicing_loan(&loan).unwrap();
        assert_certified(&loan, &format!("pay_bills_to_close {:?} @ {snap}", base.billing_model));
        let asked = asked_due(&rep, &snap);
        asked_list.push(asked);
        if asked > 0 {
            paid_dates.push(snap.clone());
            paid.push(dep(&format!("p{n}"), &snap, asked));
        }
    }

    let final_snap = add_months_iso(2026, 1, 1, end_month + 1);
    let mut final_loan = base.clone();
    final_loan.snapshot_date = if final_snap > last_snap {
        final_snap
    } else {
        last_snap
    };
    final_loan.deposits = paid.iter().chain(extra_deps.iter()).cloned().collect();
    let final_rep = evaluate_servicing_loan(&final_loan).unwrap();
    assert_certified(
        &final_loan,
        &format!("pay_bills_to_close final {:?}", base.billing_model),
    );
    let total_paid: i64 = final_loan.deposits.iter().map(|d| d.amount_cents).sum();
    (
        asked_list,
        paid_dates,
        total_paid,
        final_rep.summary.unallocated_overpayment_cents,
        final_rep.summary.payoff_quote_cents,
    )
}

#[test]
fn issue_127_exact_examples_all_three_models() {
    let snaps = ["2026-03-16", "2026-04-01", "2026-05-01", "2027-01-01"];

    // Case 1: Nothing missed — principal paid off on 2026-03-01, stays paid off forever.
    for bm in ALL_MODELS {
        for snap in snaps {
            let mut loan = base_loan(bm, 12, snap);
            loan.deposits = vec![
                dep("p0", "2026-02-01", 88_849),
                dep("p1", "2026-03-01", 88_849),
                dep_prin("p2", "2026-03-01", 841_514),
            ];
            let rep = evaluate_servicing_loan(&loan).unwrap();
            assert_eq!(rep.summary.payoff_quote_cents, 0, "#127 case1 {bm:?} {snap} payoff");
            assert_eq!(asked_due(&rep, snap), 0, "#127 case1 {bm:?} {snap} asked");
            assert!(rep.highlights.is_paid_in_full, "#127 case1 {bm:?} {snap} paid_in_full");
            assert_eq!(
                rep.highlights.paid_off_date.as_deref(),
                Some("2026-03-01"),
                "#127 case1 {bm:?} {snap} paid_off_date"
            );
            assert_certified(&loan, &format!("#127 case1 {bm:?} {snap}"));
        }
    }

    // Case 2: March missed — payoff stays constant and open bills ask exactly that payoff.
    let expected = [
        (BillingModel::DailySimpleInterest, 13_817),
        (BillingModel::MonthlyOnBalance, 9_212),
        (BillingModel::Amortized, 13_420),
    ];
    for (bm, want) in expected {
        for snap in snaps {
            let mut loan = base_loan(bm, 12, snap);
            loan.deposits = vec![
                dep("p0", "2026-02-01", 88_849),
                dep_prin("p1", "2026-03-16", 921_151),
            ];
            let rep = evaluate_servicing_loan(&loan).unwrap();
            assert_eq!(rep.summary.payoff_quote_cents, want, "#127 case2 {bm:?} {snap} payoff");
            assert_eq!(asked_due(&rep, snap), want, "#127 case2 {bm:?} {snap} asked");
            assert_eq!(rep.summary.remaining_principal_cents, 0, "#127 case2 {bm:?} {snap} rem prin");
            assert_certified(&loan, &format!("#127 case2 {bm:?} {snap}"));
        }
    }
}

#[test]
fn issue_127_edge_matrix_paid_ahead_fees_and_combined_128() {
    let later_snaps = ["2026-04-01", "2026-06-01", "2027-01-01"];

    // 1. Paid-ahead bill before principal-only payoff: unearned future interest refunded cleanly in AMORTIZED,
    //    and payoff stays $0.00 / constant across all later dates and all 3 models.
    for bm in ALL_MODELS {
        let mut init_loan = base_loan(bm, 12, "2026-03-16");
        init_loan.deposits = vec![
            dep("p1", "2026-02-01", 88_849),
            dep("p2", "2026-03-01", 88_849),
            dep("p3", "2026-03-05", 88_849), // Paid April bill ahead
        ];
        let rem_prin = evaluate_servicing_loan(&init_loan)
            .unwrap()
            .summary
            .remaining_principal_cents;
        assert!(rem_prin > 0);

        let mut day_of = init_loan.clone();
        day_of.deposits.push(dep_prin("po", "2026-03-16", rem_prin));
        let r0 = evaluate_servicing_loan(&day_of).unwrap();
        assert_certified(&day_of, &format!("#127 paid-ahead {bm:?} 2026-03-16"));
        let p0 = r0.summary.payoff_quote_cents;
        assert_eq!(r0.summary.remaining_principal_cents, 0);
        if bm == BillingModel::Amortized {
            let po_trace = r0
                .deposit_traces
                .iter()
                .find(|t| t.deposit_id == "po")
                .unwrap();
            assert!(
                po_trace.allocated_interest_cents < 0,
                "#127 paid-ahead AMORTIZED should refund unearned future interest, got {}",
                po_trace.allocated_interest_cents
            );
            assert!(r0.summary.unallocated_overpayment_cents > 0);
        }

        for snap in later_snaps {
            let mut later = day_of.clone();
            later.snapshot_date = snap.into();
            let rl = evaluate_servicing_loan(&later).unwrap();
            assert_eq!(rl.summary.payoff_quote_cents, p0, "#127 paid-ahead {bm:?} {snap} payoff");
            let total_open: i64 = rl.bills.iter().map(|b| b.remaining_due_cents).sum();
            let due_now = asked_due(&rl, snap);
            assert_eq!(
                total_open, p0,
                "#127 paid-ahead {bm:?} {snap} total_open={total_open} due_now={due_now} payoff={p0}"
            );
            assert_certified(&later, &format!("#127 paid-ahead {bm:?} {snap}"));
        }
    }

    // 2. Principal-only payoff with an unpaid per-term fee: fee stays owed until follow-up payment closes cleanly.
    for bm in ALL_MODELS {
        let mut init_loan = base_loan(bm, 12, "2026-03-01");
        init_loan.per_term_fees = vec![ServicingFeeItem {
            period: 2,
            fee_cents: 2_500,
            label: "Monthly admin fee".into(),
            ..Default::default()
        }];
        init_loan.deposits = vec![
            dep("p1", "2026-02-01", 88_849),
            ServicingDeposit {
                id: "p2".into(),
                effective_date: "2026-03-01".into(),
                amount_cents: 88_849,
                active: true,
                apply_to: vec!["INTEREST".into(), "PRINCIPAL".into()],
                ..Default::default()
            },
        ];
        let rem_prin = evaluate_servicing_loan(&init_loan)
            .unwrap()
            .summary
            .remaining_principal_cents;

        let mut after_po = init_loan.clone();
        after_po.snapshot_date = "2026-04-15".into();
        after_po.deposits.push(dep_prin("po", "2026-03-01", rem_prin));
        let ra = evaluate_servicing_loan(&after_po).unwrap();
        assert_eq!(ra.summary.remaining_principal_cents, 0);
        assert_eq!(ra.summary.unpaid_fees_cents, 2_500);
        assert_eq!(ra.summary.payoff_quote_cents, 2_500);
        assert_eq!(asked_due(&ra, "2026-04-15"), 2_500);
        assert_certified(&after_po, &format!("#127 perTermFee open {bm:?}"));

        let mut closed = after_po.clone();
        closed.snapshot_date = "2026-05-01".into();
        closed.deposits.push(dep("pf", "2026-04-15", 2_500));
        let rc = evaluate_servicing_loan(&closed).unwrap();
        assert_eq!(rc.summary.payoff_quote_cents, 0, "#127 perTermFee closed {bm:?}");
        assert!(rc.highlights.is_paid_in_full, "#127 perTermFee paid_in_full {bm:?}");
        assert_certified(&closed, &format!("#127 perTermFee closed {bm:?}"));
    }

    // 3. Combined #127 + #128: SKIP with AT_END, then applyTo: ['PRINCIPAL'] pays off principal early,
    //    then follow-up payment settles the waiting AT_END interest at $0.00 and stays CERTIFIED.
    for bm in ALL_MODELS {
        let mut init_loan = base_loan(bm, 12, "2026-04-01");
        init_loan.changes = vec![ServicingChange::Skip {
            id: "S1".into(),
            effective_date: "2026-02-01".into(),
            due_date: "2026-03-01".into(),
            interest: SkipInterestRule::AtEnd,
            extend_term: true,
            entered_date: None,
        }];
        init_loan.deposits = vec![
            dep("p1", "2026-02-01", 88_849),
            dep("p2", "2026-04-01", 88_849),
        ];
        let rem_prin = evaluate_servicing_loan(&init_loan)
            .unwrap()
            .summary
            .remaining_principal_cents;

        let mut after_po = init_loan.clone();
        after_po.snapshot_date = "2026-06-01".into();
        after_po.deposits.push(dep_prin("po", "2026-04-01", rem_prin));
        let ra = evaluate_servicing_loan(&after_po).unwrap();
        let owed = ra.summary.payoff_quote_cents;
        assert!(owed > 0, "#127+#128 {bm:?} AT_END interest must still be owed");
        assert_eq!(ra.summary.remaining_principal_cents, 0);
        assert_eq!(asked_due(&ra, "2026-06-01"), owed, "#127+#128 {bm:?} asked == payoff");
        assert_certified(&after_po, &format!("#127+#128 open {bm:?}"));

        let mut settled = after_po.clone();
        settled.snapshot_date = "2026-09-01".into();
        settled.deposits.push(dep("close", "2026-06-01", owed));
        let rs = evaluate_servicing_loan(&settled).unwrap();
        assert_eq!(rs.summary.payoff_quote_cents, 0, "#127+#128 closed {bm:?}");
        assert_eq!(rs.summary.unallocated_overpayment_cents, 0, "#127+#128 no overpay {bm:?}");
        assert!(rs.highlights.is_paid_in_full, "#127+#128 paid_in_full {bm:?}");
        assert_certified(&settled, &format!("#127+#128 closed {bm:?}"));
    }
}

#[test]
fn issue_127_randomized_sweep_120_loans_all_models() {
    let mut rng = Rng::new(0x1270_1270_ABCD_EF01);
    let mut checked = 0usize;

    for i in 0..120 {
        let principal = rng.range_i64(300_000, 3_900_000);
        let rate_pct = rng.range_i64(6, 24) as f64;
        let term = rng.range_u32(12, 60);
        let paid_months = rng.range_i64(2, 9);
        let miss_one = (i % 2) == 1;
        let pay_day = rng.range_u32(1, 28) as u8;
        let po_date = add_months_iso(2026, 1, pay_day, (paid_months + 1) as i32);

        for bm in ALL_MODELS {
            let mut loan = ServicingLoanInput {
                id: format!("R127-{i}"),
                name: "R127".into(),
                start_date: "2026-01-01".into(),
                snapshot_date: po_date.clone(),
                principal_cents: principal,
                annual_rate_bps: (rate_pct * 100.0) as i64,
                annual_rate_pct: Some(rate_pct),
                term_months: term,
                billing_model: bm,
                allocation_strategy: AllocationStrategy::Fifo,
                convention: DayCountConvention::Thirty360,
                rounding_mode: RoundingMode::RoundHalfUp,
                ..Default::default()
            };
            let sched = evaluate_servicing_loan(&loan).unwrap();
            let reg_pmt = sched.summary.regular_payment_cents;
            let mut deps: Vec<ServicingDeposit> = Vec::new();
            let mut m = 1;
            while m <= paid_months {
                if !(miss_one && m == paid_months) {
                    deps.push(dep(&format!("p{m}"), &add_months_iso(2026, 1, 1, m as i32), reg_pmt));
                }
                m += 1;
            }
            loan.deposits = deps;
            let rem_prin = evaluate_servicing_loan(&loan)
                .unwrap()
                .summary
                .remaining_principal_cents;
            if rem_prin <= 0 {
                continue;
            }
            loan.deposits.push(dep_prin("po", &po_date, rem_prin));
            let r_po = evaluate_servicing_loan(&loan).unwrap();
            let ctx = format!("#127 sweep {i} {bm:?} miss={miss_one}");
            assert_eq!(r_po.summary.remaining_principal_cents, 0, "{ctx} prin=0");
            assert_certified(&loan, &ctx);
            let want_payoff = r_po.summary.payoff_quote_cents;

            for delta_m in [1i32, 3, 10] {
                let snap = add_months_iso(2026, 1, 1, (paid_months + 1) as i32 + delta_m);
                let mut later = loan.clone();
                later.snapshot_date = snap.clone();
                let rl = evaluate_servicing_loan(&later).unwrap();
                assert_eq!(
                    rl.summary.payoff_quote_cents, want_payoff,
                    "{ctx} @ {snap} payoff drifted"
                );
                assert_eq!(
                    asked_due(&rl, &snap),
                    want_payoff,
                    "{ctx} @ {snap} asked != payoff"
                );
                if want_payoff == 0 {
                    assert!(rl.highlights.is_paid_in_full, "{ctx} @ {snap} reopened");
                }
                assert_certified(&later, &format!("{ctx} @ {snap}"));
            }
            checked += 1;
        }
    }
    assert!(checked >= 350, "expected >=350 sweep checks, got {checked}");
}

#[test]
fn issue_128_exact_examples_and_rate_cut_all_three_models() {
    let skip = ServicingChange::Skip {
        id: "S".into(),
        effective_date: "2026-02-01".into(),
        due_date: "2026-03-01".into(),
        interest: SkipInterestRule::AtEnd,
        extend_term: true,
        entered_date: None,
    };
    let raise = ServicingChange::Payment {
        id: "P".into(),
        effective_date: "2026-02-01".into(),
        first_due_date: "2026-02-01".into(),
        last_due_date: None,
        payment_cents: 65_000,
        entered_date: None,
    };
    let extra = dep_prin("x", "2026-05-01", 200_000);

    // Case 1: $2,000 extra principal on 2026-05-01
    let case1_expected = [
        (BillingModel::DailySimpleInterest, 3_592, 1_097_979),
        (BillingModel::MonthlyOnBalance, 3_592, 1_097_979),
        (BillingModel::Amortized, 40_391, 1_134_778),
    ];
    for (bm, want_last, want_total) in case1_expected {
        let mut loan = base_loan(bm, 24, "2026-02-01");
        loan.changes = vec![skip.clone()];
        let (asked, _dates, total, overpay, payoff) =
            pay_bills_to_close(&loan, std::slice::from_ref(&extra), 1, 25);
        let nonzero: Vec<i64> = asked.into_iter().filter(|&v| v > 0).collect();
        assert_eq!(*nonzero.last().unwrap(), want_last, "#128 case1 {bm:?} last bill");
        assert_eq!(total, want_total, "#128 case1 {bm:?} total paid");
        assert_eq!(overpay, 0, "#128 case1 {bm:?} overpay");
        assert_eq!(payoff, 0, "#128 case1 {bm:?} payoff");
    }

    // Case 2: Payment raised to $650
    for bm in ALL_MODELS {
        let mut loan = base_loan(bm, 24, "2026-02-01");
        loan.changes = vec![skip.clone(), raise.clone()];
        let (asked, dates, total, overpay, payoff) = pay_bills_to_close(&loan, &[], 1, 25);
        let nonzero: Vec<i64> = asked.into_iter().filter(|&v| v > 0).collect();
        assert_eq!(*nonzero.last().unwrap(), 60_776, "#128 case2 {bm:?} last bill");
        assert_eq!(dates.last().map(String::as_str), Some("2027-07-01"), "#128 case2 {bm:?} final date");
        assert_eq!(total, 1_100_776, "#128 case2 {bm:?} total paid");
        assert_eq!(overpay, 0, "#128 case2 {bm:?} overpay");
        assert_eq!(payoff, 0, "#128 case2 {bm:?} payoff");
    }

    // Case 3: Rate cut 12% -> 6% with KEEP
    let cut = ServicingChange::Rate {
        id: "R".into(),
        effective_date: "2026-04-01".into(),
        annual_rate_bps: 0,
        annual_rate_pct: Some(6.0),
        payment: RateChangePaymentRule::Keep,
        until: None,
        first_due_date: None,
        entered_date: None,
        ignore_floor: false,
        ignore_cap: false,
    };
    for bm in ALL_MODELS {
        let mut loan = base_loan(bm, 24, "2026-02-01");
        loan.changes = vec![skip.clone(), cut.clone()];
        let (asked, dates, total, overpay, payoff) = pay_bills_to_close(&loan, &[], 1, 25);
        let nonzero_count = asked.iter().filter(|&&v| v > 0).count();
        assert!(nonzero_count < 24, "#128 rate cut {bm:?} should finish early (got {nonzero_count})");
        assert!(total > 1_000_000 && total < 1_130_000, "#128 rate cut {bm:?} total={total}");
        assert_eq!(overpay, 0, "#128 rate cut {bm:?} overpay");
        assert_eq!(payoff, 0, "#128 rate cut {bm:?} payoff");
        assert!(!dates.is_empty());
    }
}

#[test]
fn issue_128_randomized_sweep_90_loans_all_models() {
    let mut rng = Rng::new(0x1280_5678_9ABC_DEF0);

    for i in 0..90 {
        let principal = rng.range_i64(300_000, 2_200_000);
        let rate_pct = rng.range_i64(6, 24) as f64;
        let term = rng.range_u32(12, 36);
        let skip_m = rng.range_i64(2, 4);
        let mode = i % 3;

        for bm in ALL_MODELS {
            let mut loan = ServicingLoanInput {
                id: format!("R128-{i}"),
                name: "R128".into(),
                start_date: "2026-01-01".into(),
                snapshot_date: "2026-02-01".into(),
                principal_cents: principal,
                annual_rate_bps: (rate_pct * 100.0) as i64,
                annual_rate_pct: Some(rate_pct),
                term_months: term,
                billing_model: bm,
                allocation_strategy: AllocationStrategy::Fifo,
                convention: DayCountConvention::Thirty360,
                rounding_mode: RoundingMode::RoundHalfUp,
                ..Default::default()
            };
            let base_rep = evaluate_servicing_loan(&loan).unwrap();
            let reg_pmt = base_rep.summary.regular_payment_cents;
            let skip_due = add_months_iso(2026, 1, 1, skip_m as i32);
            loan.changes.push(ServicingChange::Skip {
                id: "S".into(),
                effective_date: add_months_iso(2026, 1, 1, (skip_m - 1) as i32),
                due_date: skip_due,
                interest: SkipInterestRule::AtEnd,
                extend_term: true,
                entered_date: None,
            });
            let mut extras: Vec<ServicingDeposit> = Vec::new();
            if mode == 0 {
                let extra_amt = (principal / 5).max(50_000);
                extras.push(dep_prin("x", &add_months_iso(2026, 1, 1, (skip_m + 2) as i32), extra_amt));
            } else if mode == 1 {
                let new_pmt = reg_pmt + (reg_pmt / 3).max(5_000);
                loan.changes.push(ServicingChange::Payment {
                    id: "P".into(),
                    effective_date: "2026-02-01".into(),
                    first_due_date: "2026-02-01".into(),
                    last_due_date: None,
                    payment_cents: new_pmt,
                    entered_date: None,
                });
            } else {
                let cut_pct = (rate_pct / 2.0).max(1.0);
                loan.changes.push(ServicingChange::Rate {
                    id: "R".into(),
                    effective_date: "2026-03-01".into(),
                    annual_rate_bps: 0,
                    annual_rate_pct: Some(cut_pct),
                    payment: RateChangePaymentRule::Keep,
                    until: None,
                    first_due_date: None,
                    entered_date: None,
                    ignore_floor: false,
                    ignore_cap: false,
                });
            }

            let (asked, _dates, total, overpay, payoff) =
                pay_bills_to_close(&loan, &extras, 1, (term + 1) as i32);
            let ctx = format!("#128 sweep {i} mode={mode} {bm:?}");
            assert_eq!(overpay, 0, "{ctx} overpay={overpay}");
            assert_eq!(payoff, 0, "{ctx} payoff={payoff}");
            assert!(total > principal, "{ctx} total <= principal");

            // Check no phantom gap of zero-bills followed by a nonzero bill.
            let mut saw_trailing_zero = false;
            let mut saw_nonzero = false;
            for (idx, &a) in asked.iter().enumerate() {
                if (idx + 1) as i64 == skip_m {
                    continue;
                }
                if a > 0 {
                    assert!(
                        !saw_trailing_zero,
                        "{ctx} reopened bill after finishing at idx {idx}: asked={asked:?}"
                    );
                    saw_nonzero = true;
                } else if saw_nonzero {
                    saw_trailing_zero = true;
                }
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn run_takeover_vs_single_piece(
    bm: BillingModel,
    principal: i64,
    rate_pct: f64,
    term: u32,
    paid_before: i64,
    missed: i64,
    interest: SkipInterestRule,
    skip_offset_after_ho: i64,
    ctx: &str,
) -> (i64, i64, i64, i64) {
    let ho_month = paid_before + missed;
    let ho_date = add_months_iso(2026, 1, 1, ho_month as i32);
    let mut base = ServicingLoanInput {
        id: "A".into(),
        name: "A".into(),
        start_date: "2026-01-01".into(),
        snapshot_date: ho_date.clone(),
        principal_cents: principal,
        annual_rate_bps: (rate_pct * 100.0) as i64,
        annual_rate_pct: Some(rate_pct),
        term_months: term,
        billing_model: bm,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfUp,
        ..Default::default()
    };
    let reg_pmt = evaluate_servicing_loan(&base).unwrap().summary.regular_payment_cents;
    base.contract_payment_cents = Some(reg_pmt);

    let paid_pre: Vec<ServicingDeposit> = (1..=paid_before)
        .map(|m| dep(&format!("pre{m}"), &add_months_iso(2026, 1, 1, m as i32), reg_pmt))
        .collect();
    base.deposits = paid_pre.clone();
    let opening = evaluate_servicing_loan(&base).unwrap().closing_snapshot;

    let skip_eff = add_months_iso(2026, 1, 10, ho_month as i32);
    let skip_due = add_months_iso(2026, 1, 1, (ho_month + skip_offset_after_ho) as i32);
        let skip_change = ServicingChange::Skip {
            id: "S".into(),
            effective_date: skip_eff,
            due_date: skip_due.clone(),
            interest,
            extend_term: true,
            entered_date: None,
        };

    let mut results = Vec::new();
    for taken_over in [false, true] {
        let mut deps: Vec<ServicingDeposit> = if taken_over { Vec::new() } else { paid_pre.clone() };
        let mut skip_payoff = 0i64;
        let mut next_asked = 0i64;
        let mut last_asked = 0i64;
        let mut total_after = 0i64;
        let end_m = (term + 1) as i32;
        for n in (ho_month + 1) as i32..=end_m {
            let snap = add_months_iso(2026, 1, 1, n);
            let mut loan = base.clone();
            loan.snapshot_date = snap.clone();
            loan.deposits = deps.clone();
            loan.changes = vec![skip_change.clone()];
            if taken_over {
                loan.opening = Some(opening.clone());
            }
            let rep = evaluate_servicing_loan(&loan).unwrap();
            assert_certified(&loan, &format!("{ctx} taken_over={taken_over} @ {snap}"));
            let asked = asked_due(&rep, &snap);
            if n == (ho_month + skip_offset_after_ho) as i32 {
                skip_payoff = rep.summary.payoff_quote_cents;
            }
            if n == (ho_month + skip_offset_after_ho + 1) as i32 {
                next_asked = asked;
            }
            if n == end_m {
                last_asked = asked;
            }
            total_after += asked;
            if asked > 0 {
                deps.push(dep(&format!("q{n}"), &snap, asked));
            }
        }
        results.push((skip_payoff, next_asked, last_asked, total_after));
    }

    assert_eq!(
        results[1], results[0],
        "{ctx}: taken_over {:?} != single_piece {:?}",
        results[1], results[0]
    );
    results[0]
}

#[test]
fn issue_130_exact_table_and_handover_matrix() {
    // Exact 4 rows from Issue #130 (with contractPaymentCents = 88849, 1 paid, 2 missed, skip 2026-06-01)
    let (p_w, _, l_w, _) = run_takeover_vs_single_piece(
        BillingModel::MonthlyOnBalance,
        1_000_000,
        12.0,
        12,
        1,
        2,
        SkipInterestRule::Waived,
        2,
        "#130 WAIVED MOB",
    );
    assert_eq!(p_w, 682_240);
    assert_eq!(l_w, 91_443);

    let (_, _, l_ae, _) = run_takeover_vs_single_piece(
        BillingModel::MonthlyOnBalance,
        1_000_000,
        12.0,
        12,
        1,
        2,
        SkipInterestRule::AtEnd,
        2,
        "#130 AT_END MOB",
    );
    assert_eq!(l_ae, 98_265);

    for bm in [BillingModel::MonthlyOnBalance, BillingModel::DailySimpleInterest] {
        let (_, july, last, _) = run_takeover_vs_single_piece(
            bm,
            1_000_000,
            12.0,
            12,
            1,
            2,
            SkipInterestRule::NextBill,
            2,
            &format!("#130 NEXT_BILL {bm:?}"),
        );
        assert_eq!(july, 95_647, "#130 NEXT_BILL {bm:?} july");
        assert_eq!(last, 91_468, "#130 NEXT_BILL {bm:?} last");
    }

    // Due-date handover with 1, 2, and 3 missed bills × all 4 SKIP rules × all 3 models
    for missed in [1i64, 2, 3] {
        for rule in ALL_SKIP_RULES {
            for bm in ALL_MODELS {
                run_takeover_vs_single_piece(
                    bm,
                    1_000_000,
                    12.0,
                    12,
                    1,
                    missed,
                    rule,
                    2,
                    &format!("#130 matrix missed={missed} {rule:?} {bm:?}"),
                );
            }
        }
    }
}

#[test]
fn issue_130_randomized_sweep_60_loans_all_models_and_rules() {
    let mut rng = Rng::new(0x1300_2468_ACE0_1357);

    for i in 0..60 {
        let principal = rng.range_i64(300_000, 2_200_000);
        let rate_pct = rng.range_i64(6, 24) as f64;
        let term = rng.range_u32(12, 36);
        let missed = rng.range_i64(1, 3);
        let rule = *rng.pick(&ALL_SKIP_RULES);
        let bm = *rng.pick(&ALL_MODELS);

        run_takeover_vs_single_piece(
            bm,
            principal,
            rate_pct,
            term,
            1,
            missed,
            rule,
            2,
            &format!("#130 sweep {i} missed={missed} {rule:?} {bm:?}"),
        );
    }
}
