//! Comprehensive regression suite for GitHub Issues #119, #120, #121, #122, #123, #124, #125
//! plus the two bonus certification bugs uncovered by #123's 36,000-loan sweep.
//!
//! Includes exact hand-model / issue reproduction tables, cross-model parity checks,
//! nice-to-have feature tests, error validations, and deterministic randomized sweeps.

use twinpencils_core::calendar::DayCountConvention;
use twinpencils_core::date::{days_in_month, Ymd};
use twinpencils_core::formal_proofs::certify_servicing_loan;
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{
    evaluate_servicing_loan, find_modification_terms, split_between_owners, AllocationStrategy,
    BillingModel, DatedFeeKind, FindModificationTermsInput, LateFeeCalcMode,
    ModifyPastDueBillsRule, ModifyUnpaidInterestRule, OwnerShareSpec, OwnerSplitCashFlow,
    OwnerSplitFeesRecipient, RateChangePaymentRule, ServicingBalanceMod, ServicingChange,
    ServicingDatedFee, ServicingDeposit, ServicingLateFeeCalculation, ServicingLateFeeRule,
    ServicingLoanInput, SkipInterestRule, SplitBetweenOwnersInput, TermChangePaymentRule,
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

    fn pick<'a, T>(&mut self, slice: &'a [T]) -> &'a T {
        &slice[(self.next_u64() as usize) % slice.len()]
    }

    fn chance(&mut self, num: u64, den: u64) -> bool {
        (self.next_u64() % den) < num
    }
}

fn add_months_iso(y: i32, m: u8, d: u8, delta: i32) -> String {
    let total = y * 12 + (m as i32 - 1) + delta;
    let ny = total.div_euclid(12);
    let nm = (total.rem_euclid(12) + 1) as u8;
    let dim = days_in_month(ny, nm);
    format!("{:04}-{:02}-{:02}", ny, nm, d.min(dim))
}

fn base_loan(bm: BillingModel, snap: &str) -> ServicingLoanInput {
    ServicingLoanInput {
        id: "T".into(),
        name: "T".into(),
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

fn dep_apply(id: &str, eff: &str, cents: i64, bucket: &str) -> ServicingDeposit {
    ServicingDeposit {
        id: id.into(),
        effective_date: eff.into(),
        amount_cents: cents,
        active: true,
        apply_to: vec![bucket.into()],
        ..Default::default()
    }
}

fn late_fee(id: &str, eff: &str, cents: i64) -> ServicingDatedFee {
    ServicingDatedFee {
        id: id.into(),
        effective_date: eff.into(),
        amount_cents: cents,
        kind: DatedFeeKind::Late,
        ..Default::default()
    }
}

fn flat_late_rule(grace_days: u32, flat_cents: i64, apply_to_loan: bool) -> ServicingLateFeeRule {
    ServicingLateFeeRule {
        grace_days,
        extend_grace_to_business_day: false,
        calculation: ServicingLateFeeCalculation {
            mode: LateFeeCalcMode::FlatCents,
            flat_cents: Some(flat_cents),
            rate_bps: None,
            rate_pct: None,
            min_cents: None,
            max_cents: None,
        },
        max_occurrences_per_period: 1,
        anti_pyramiding: true,
        apply_to_loan,
        assess_on_skipped: false,
        assess_while_suspended: false,
        holiday_calendar: None,
        custom_holidays: Vec::new(),
    }
}

fn assert_certified(loan: &ServicingLoanInput, ctx: &str) {
    let cert = certify_servicing_loan(loan)
        .unwrap_or_else(|e| panic!("{ctx}: certify error: {e}"));
    assert_eq!(
        cert.status,
        "CERTIFIED",
        "{ctx}: expected CERTIFIED, got {}: {:?}",
        cert.status,
        cert.invariants
            .iter()
            .filter(|i| !i.passed)
            .collect::<Vec<_>>()
    );
}

fn pay_listed_open_bills(loan: &ServicingLoanInput, end_snap: &str) -> i64 {
    let rep = evaluate_servicing_loan(loan).unwrap();
    let mut closed = loan.clone();
    closed.snapshot_date = end_snap.into();
    for b in rep.bills.iter().filter(|b| b.remaining_due_cents > 0) {
        closed.deposits.push(dep(
            &format!("close_b{}", b.bill_no),
            &b.due_date,
            b.remaining_due_cents,
        ));
    }
    evaluate_servicing_loan(&closed)
        .unwrap()
        .summary
        .payoff_quote_cents
}

fn level_pmt_cents(principal: i64, monthly_rate: f64, n: u32) -> i64 {
    if n == 0 {
        return 0;
    }
    if monthly_rate == 0.0 {
        return ((principal as f64) / (n as f64)).round() as i64;
    }
    let p = principal as f64;
    let factor = (1.0 + monthly_rate).powi(-(n as i32));
    (p * monthly_rate / (1.0 - factor)).round() as i64
}

// ==================== ISSUE #119: INTEREST-ONLY LOANS ====================

#[test]
fn issue_119_exact_three_examples_all_models() {
    for bm in ALL_MODELS {
        // Example 1: $500 paid on first IO due date ($100 due, $400 paid ahead)
        let mut ahead = base_loan(bm, "2026-02-01");
        ahead.interest_only_periods = 6;
        ahead.deposits = vec![dep("p1", "2026-02-01", 50_000)];
        let r1 = evaluate_servicing_loan(&ahead).unwrap();
        for b in &r1.bills {
            assert!(
                b.total_paid_cents <= b.total_due_cents,
                "#119.1 {bm:?} bill {} paid {} > due {}",
                b.bill_no,
                b.total_paid_cents,
                b.total_due_cents
            );
        }
        assert_certified(&ahead, &format!("#119.1 {bm:?}"));
        let owed = pay_listed_open_bills(&ahead, "2027-01-01");
        assert_eq!(owed, 0, "#119.1 {bm:?} owed after all listed bills");
        if matches!(
            bm,
            BillingModel::DailySimpleInterest | BillingModel::MonthlyOnBalance
        ) {
            for (idx, bill) in r1.bills.iter().enumerate().take(5).skip(1) {
                assert_eq!(
                    bill.total_paid_cents, 9_600,
                    "#119.1 {bm:?} bill {} paid",
                    idx + 1
                );
                assert_eq!(
                    bill.total_due_cents, 9_600,
                    "#119.1 {bm:?} bill {} due",
                    idx + 1
                );
            }
            assert_eq!(r1.bills[5].remaining_due_cents, 8_000, "#119.1 {bm:?} bill 6 rem");
            assert_eq!(
                r1.bills.last().unwrap().total_due_cents,
                172_131,
                "#119.1 {bm:?} last bill"
            );
        }

        // Example 2: $25 late fee taken out of first $100 IO payment -> payoff $10,025.00 + clean handoff
        let mut with_fee = base_loan(bm, "2026-02-01");
        with_fee.interest_only_periods = 6;
        with_fee.fees = vec![late_fee("F", "2026-02-01", 2_500)];
        with_fee.deposits = vec![dep("p1", "2026-02-01", 10_000)];
        let r2 = evaluate_servicing_loan(&with_fee).unwrap();
        assert_eq!(
            r2.summary.payoff_quote_cents, 1_002_500,
            "#119.2 {bm:?} payoff after $25 late fee"
        );
        assert_certified(&with_fee, &format!("#119.2 {bm:?}"));

        // Handoff at 2026-02-01 preserves $10,025.00 with 0c drift
        let snap = r2.closing_snapshot.clone();
        let mut ho = base_loan(bm, "2026-02-01");
        ho.start_date = snap.as_of.clone();
        ho.principal_cents = snap.principal_cents;
        ho.term_months = snap.payments_left;
        ho.opening = Some(snap);
        let r2_ho = evaluate_servicing_loan(&ho).unwrap();
        assert_eq!(
            r2_ho.summary.payoff_quote_cents, 1_002_500,
            "#119.2 {bm:?} handoff payoff"
        );

        // Example 3: $2,000 extra principal on 02-01 -> bill 2 drops to $80.00 across all 3 models
        let mut extra = base_loan(bm, "2026-02-01");
        extra.interest_only_periods = 6;
        extra.deposits = vec![
            dep("p1", "2026-02-01", 10_000),
            dep_apply("p2", "2026-02-01", 200_000, "PRINCIPAL"),
        ];
        let r3 = evaluate_servicing_loan(&extra).unwrap();
        assert_eq!(r3.bills[1].total_due_cents, 8_000, "#119.3 {bm:?} bill 2");
        assert_certified(&extra, &format!("#119.3 {bm:?}"));

        // Mid-month curtailment on 02-16 splits bill 2 interest (~$90) on DSI/AMORTIZED (and MOB BY_DAYS);
        // under default MOB WHOLE, bill 2 uses the reduced balance ($80.00).
        let mut mid = base_loan(bm, "2026-02-16");
        mid.interest_only_periods = 6;
        mid.deposits = vec![
            dep("p1", "2026-02-01", 10_000),
            dep_apply("p2", "2026-02-16", 200_000, "PRINCIPAL"),
        ];
        let r3_mid = evaluate_servicing_loan(&mid).unwrap();
        if bm == BillingModel::MonthlyOnBalance {
            assert_eq!(r3_mid.bills[1].total_due_cents, 8_000, "#119.3 mid-month MOB WHOLE");
            let mut mid_bd = mid.clone();
            mid_bd.partial_months = twinpencils_core::servicing::PartialMonthRule::ByDays;
            let r3_mid_bd = evaluate_servicing_loan(&mid_bd).unwrap();
            assert!(
                (8_900..=9_100).contains(&r3_mid_bd.bills[1].total_due_cents),
                "#119.3 mid-month MOB BY_DAYS bill 2 = {}",
                r3_mid_bd.bills[1].total_due_cents
            );
            assert_certified(&mid_bd, "#119.3 mid MOB BY_DAYS");
        } else {
            assert!(
                (8_900..=9_100).contains(&r3_mid.bills[1].total_due_cents),
                "#119.3 mid-month {bm:?} bill 2 = {}",
                r3_mid.bills[1].total_due_cents
            );
        }
        assert_certified(&mid, &format!("#119.3 mid {bm:?}"));
    }

    // Combined paid-ahead + curtailment + AMORTIZED mid-period balanceModification (F3 case 12 class)
    for bm in ALL_MODELS {
        let mut comb = base_loan(bm, "2026-02-16");
        comb.interest_only_periods = 6;
        comb.deposits = vec![
            dep("p1", "2026-02-01", 35_000),
            dep_apply("p2", "2026-02-16", 150_000, "PRINCIPAL"),
        ];
        let rc = evaluate_servicing_loan(&comb).unwrap();
        for b in &rc.bills {
            assert!(
                b.total_paid_cents <= b.total_due_cents,
                "#119 combined {bm:?} bill {} paid {} > due {}",
                b.bill_no,
                b.total_paid_cents,
                b.total_due_cents
            );
        }
        assert_certified(&comb, &format!("#119 combined {bm:?}"));
        assert_eq!(
            pay_listed_open_bills(&comb, "2027-01-01"),
            0,
            "#119 combined {bm:?} closure"
        );
    }

    // Exact F3 case 12 regression: AMORTIZED IO + mid-period balance modification before later deposit
    let mut f3_12 = ServicingLoanInput {
        id: "F3-12-REG".into(),
        name: "F3-12".into(),
        start_date: "2026-07-12".into(),
        snapshot_date: "2026-08-07".into(),
        principal_cents: 1_990_535,
        annual_rate_bps: 561,
        annual_rate_pct: Some(5.61),
        term_months: 14,
        billing_model: BillingModel::Amortized,
        allocation_strategy: AllocationStrategy::CustomOrder,
        custom_waterfall: vec!["FEES".into(), "PRINCIPAL".into(), "INTEREST".into()],
        convention: DayCountConvention::ThirtyActual,
        rounding_mode: RoundingMode::RoundHalfDown,
        interest_only_periods: 1,
        skipped_periods: vec![2],
        balance_modifications: vec![ServicingBalanceMod {
            id: "BM1".into(),
            effective_date: "2026-08-01".into(),
            amount_cents: -171_081,
            reason: "Adjustment".into(),
            ..Default::default()
        }],
        ..Default::default()
    };
    assert_certified(&f3_12, "#119 F3-12");
    assert_eq!(pay_listed_open_bills(&f3_12, "2027-09-12"), 0);
    f3_12.deposits.push(dep("D0", "2026-11-12", 516_330));
    assert_certified(&f3_12, "#119 F3-12 with future dep");
}

#[test]
fn issue_119_randomized_io_sweep_all_models() {
    let mut rng = Rng::new(0x0119_2026_CAFE_0001);
    for i in 0..100 {
        let principal = rng.range_i64(500_000, 3_000_000);
        let rate_bps = rng.range_i64(700, 2_900);
        let term = rng.range_u32(12, 36);
        let io_periods = rng.range_u32(4, 8).min(term - 2);
        let io_pmt = ((principal as i128 * rate_bps as i128) / (12 * 10_000)) as i64;
        let mult = rng.range_i64(2, 6);
        let pay_amt = io_pmt * mult;
        let has_fee = rng.chance(1, 3);
        let has_extra = rng.chance(1, 3);

        // 1. On-time IO due-date parity across all 3 models before any overpayment
        let mut payoffs = Vec::new();
        for bm in ALL_MODELS {
            let mut l = ServicingLoanInput {
                id: format!("IO-PAR-{i}"),
                name: "IO".into(),
                start_date: "2026-01-01".into(),
                snapshot_date: "2026-04-01".into(),
                principal_cents: principal,
                annual_rate_bps: rate_bps,
                annual_rate_pct: Some(rate_bps as f64 / 100.0),
                term_months: term,
                interest_only_periods: io_periods,
                billing_model: bm,
                allocation_strategy: AllocationStrategy::Fifo,
                convention: DayCountConvention::Thirty360,
                rounding_mode: RoundingMode::RoundHalfUp,
                deposits: vec![
                    dep("p1", "2026-02-01", io_pmt),
                    dep("p2", "2026-03-01", io_pmt),
                    dep("p3", "2026-04-01", io_pmt),
                ],
                ..Default::default()
            };
            let rep = evaluate_servicing_loan(&l).unwrap();
            payoffs.push(rep.summary.payoff_quote_cents);

            // 2. Paid-ahead + optional late fee + optional extra principal
            l.snapshot_date = "2026-02-01".into();
            l.deposits = vec![dep("p1", "2026-02-01", pay_amt)];
            if has_extra {
                l.deposits.push(dep_apply("ex", "2026-02-01", principal / 10, "PRINCIPAL"));
            }
            if has_fee {
                l.fees = vec![late_fee("F1", "2026-02-01", 2_500)];
            }
            let r = evaluate_servicing_loan(&l).unwrap();
            for b in &r.bills {
                assert!(
                    b.total_paid_cents <= b.total_due_cents,
                    "#119 sweep {i} {bm:?} bill {} paid {} > due {}",
                    b.bill_no,
                    b.total_paid_cents,
                    b.total_due_cents
                );
            }
            assert_certified(&l, &format!("#119 sweep {i} {bm:?}"));
            let end = add_months_iso(2026, 1, 1, term as i32 + 1);
            let owed = pay_listed_open_bills(&l, &end);
            assert_eq!(owed, 0, "#119 sweep {i} {bm:?} residual owed after listed bills");
        }
        assert!(
            (payoffs[0] - payoffs[1]).abs() <= 1 && (payoffs[0] - payoffs[2]).abs() <= 1,
            "#119 sweep {i} 30/360 on-time payoff parity {payoffs:?}"
        );
    }
}

// ==================== ISSUE #120: MODIFY SET-ASIDE & FIND_MODIFICATION_TERMS ====================

#[test]
fn issue_120_exact_four_examples_all_models() {
    let make_paid = |n: usize| -> Vec<ServicingDeposit> {
        (0..n)
            .map(|i| dep(&format!("p{}", i + 1), &add_months_iso(2026, 2, 1, i as i32), 88_849))
            .collect()
    };
    for bm in ALL_MODELS {
        // 1. MODIFY with $1,000 set aside, 7 payments left -> 6 of $739.86, last $1,739.86
        let mut l1 = base_loan(bm, "2026-06-01");
        l1.deposits = make_paid(5);
        l1.changes = vec![ServicingChange::Modify {
            id: "M".into(),
            effective_date: "2026-06-01".into(),
            entered_date: None,
            first_due_date: "2026-07-01".into(),
            annual_rate_bps: None,
            annual_rate_pct: None,
            payments: Some(7),
            payment_cents: None,
            unpaid_interest: ModifyUnpaidInterestRule::AddToPrincipal,
            past_due_bills: ModifyPastDueBillsRule::Clear,
            set_aside_cents: Some(100_000),
            reason: String::new(),
            ignore_floor: false,
            ignore_cap: false,
        }];
        let r1 = evaluate_servicing_loan(&l1).unwrap();
        let m = &r1.modifications[0];
        assert_eq!(m.payment_cents, 73_986, "#120.1 {bm:?} payment");
        assert_eq!(m.last_payment_cents, 173_986, "#120.1 {bm:?} last payment");
        assert!(((m.last_payment_cents - m.set_aside_cents) - m.payment_cents).abs() <= 5);
        assert_certified(&l1, &format!("#120.1 {bm:?}"));

        // 2. findModificationTerms with set-aside target $740.00
        let mut l2 = base_loan(bm, "2026-06-01");
        l2.deposits = make_paid(5);
        let t2 = find_modification_terms(&FindModificationTermsInput {
            loan: l2,
            effective_date: "2026-06-01".into(),
            first_due_date: "2026-07-01".into(),
            target_payment_cents: 74_000,
            min_annual_rate_pct: None,
            max_added_payments: None,
            max_total_payments: None,
            max_set_aside_cents: Some(300_000),
            unpaid_interest: ModifyUnpaidInterestRule::AddToPrincipal,
            past_due_bills: ModifyPastDueBillsRule::Clear,
            rate_step_bps: None,
        })
        .unwrap();
        assert_eq!(t2.reached_target, t2.achieved_payment_cents <= 74_000);
        assert!(t2.reached_target, "#120.2 {bm:?} reached");
        assert_eq!(t2.achieved_payment_cents, 74_000, "#120.2 {bm:?} achieved");

        // 3. Two missed payments, target $740.00, up to +12 payments
        let mut l3 = base_loan(bm, "2026-06-10");
        l3.deposits = make_paid(3);
        let t3 = find_modification_terms(&FindModificationTermsInput {
            loan: l3,
            effective_date: "2026-06-10".into(),
            first_due_date: "2026-07-01".into(),
            target_payment_cents: 74_000,
            min_annual_rate_pct: None,
            max_added_payments: Some(12),
            max_total_payments: None,
            max_set_aside_cents: None,
            unpaid_interest: ModifyUnpaidInterestRule::Keep,
            past_due_bills: ModifyPastDueBillsRule::Clear,
            rate_step_bps: None,
        })
        .unwrap();
        assert_eq!(t3.reached_target, t3.achieved_payment_cents <= 74_000);
        assert!(t3.reached_target);
        match bm {
            BillingModel::DailySimpleInterest => {
                assert_eq!((t3.payments, t3.achieved_payment_cents), (12, 68_960));
            }
            BillingModel::MonthlyOnBalance => {
                assert_eq!((t3.payments, t3.achieved_payment_cents), (12, 68_960));
            }
            BillingModel::Amortized => {
                // #170: Pre-modify stub Jun 1 -> Jun 10 ($17.93 on scheduled balance $5,977.91)
                // is now preserved instead of dropped (+$1.58/mo: 68_688 -> 68_846).
                assert_eq!((t3.payments, t3.achieved_payment_cents), (12, 68_846));
            }
        }

        // 4. First payment 7 weeks away, target $700.00
        let mut l4 = base_loan(bm, "2026-06-10");
        l4.deposits = make_paid(5);
        let t4 = find_modification_terms(&FindModificationTermsInput {
            loan: l4,
            effective_date: "2026-06-10".into(),
            first_due_date: "2026-08-01".into(),
            target_payment_cents: 70_000,
            min_annual_rate_pct: None,
            max_added_payments: Some(12),
            max_total_payments: None,
            max_set_aside_cents: None,
            unpaid_interest: ModifyUnpaidInterestRule::AddToPrincipal,
            past_due_bills: ModifyPastDueBillsRule::Clear,
            rate_step_bps: None,
        })
        .unwrap();
        assert_eq!(t4.reached_target, t4.achieved_payment_cents <= 70_000);
        assert!(t4.reached_target);
        // #170: With mid-month MODIFY pre-stub accrued and partial first period counted by days,
        // MONTHLY_ON_BALANCE now matches DSI and AMORTIZED at (10, 63_744) instead of dropping Jun 1->10.
        if bm == BillingModel::MonthlyOnBalance {
            assert_eq!((t4.payments, t4.achieved_payment_cents), (10, 63_744));
        } else {
            assert_eq!(t4.payments, 10);
            assert!((t4.achieved_payment_cents - 63_744).abs() <= 5);
        }
    }
}

#[test]
fn issue_120_randomized_find_modification_terms_minimal_relief() {
    let mut rng = Rng::new(0x0120_2026_CAFE_0002);
    for i in 0..60 {
        let paid = rng.range_u32(2, 5);
        let missed = rng.range_u32(0, 2);
        let eff_idx = paid + missed;
        let eff = add_months_iso(2026, 2, 10, eff_idx as i32);
        let first_due = add_months_iso(2026, 2, 1, eff_idx as i32 + 1);
        let target = rng.range_i64(45_000, 82_000);
        let min_rate = if rng.chance(1, 2) {
            Some(rng.range_i64(300, 900) as f64 / 100.0)
        } else {
            None
        };
        let max_add = if rng.chance(1, 2) {
            Some(rng.range_u32(2, 12))
        } else {
            None
        };
        let max_sa = if rng.chance(1, 2) {
            Some(rng.range_i64(50_000, 250_000))
        } else {
            None
        };
        for bm in ALL_MODELS {
            let mut loan = base_loan(bm, &eff);
            loan.deposits = (0..paid)
                .map(|k| dep(&format!("p{}", k + 1), &add_months_iso(2026, 2, 1, k as i32), 88_849))
                .collect();
            let req = FindModificationTermsInput {
                loan: loan.clone(),
                effective_date: eff.clone(),
                first_due_date: first_due.clone(),
                target_payment_cents: target,
                min_annual_rate_pct: min_rate,
                max_added_payments: max_add,
                max_total_payments: None,
                max_set_aside_cents: max_sa,
                unpaid_interest: ModifyUnpaidInterestRule::AddToPrincipal,
                past_due_bills: ModifyPastDueBillsRule::Clear,
                rate_step_bps: Some(5),
            };
            let res = find_modification_terms(&req).unwrap();
            assert_eq!(
                res.reached_target,
                res.achieved_payment_cents <= target,
                "#120 sweep {i} {bm:?} reached_target mismatch"
            );

            // Re-run real MODIFY with the proposed change and confirm exact match
            let mut verify = loan.clone();
            verify.changes.push(res.proposed_change.clone());
            let vr = evaluate_servicing_loan(&verify).unwrap();
            let vm = vr.modifications.last().unwrap();
            assert_eq!(vm.payment_cents, res.achieved_payment_cents);
            assert_eq!(vm.set_aside_cents, res.set_aside_cents);

            // Minimal-relief optimality check: slightly less relief must exceed target
            if res.reached_target {
                let eval_less = |sa: i64, r_pct: f64, n: u32| -> i64 {
                    let mut c = loan.clone();
                    c.changes.push(ServicingChange::Modify {
                        id: "LESS".into(),
                        effective_date: eff.clone(),
                        entered_date: None,
                        first_due_date: first_due.clone(),
                        annual_rate_bps: None,
                        annual_rate_pct: Some(r_pct),
                        payments: Some(n),
                        payment_cents: None,
                        unpaid_interest: ModifyUnpaidInterestRule::AddToPrincipal,
                        past_due_bills: ModifyPastDueBillsRule::Clear,
                        set_aside_cents: if sa > 0 { Some(sa) } else { None },
                        reason: String::new(),
                        ignore_floor: false,
                        ignore_cap: false,
                    });
                    evaluate_servicing_loan(&c).unwrap().modifications[0].payment_cents
                };
                if res.set_aside_cents >= 500 {
                    assert!(
                        eval_less(res.set_aside_cents - 500, res.annual_rate_pct, res.payments)
                            > target,
                        "#120 sweep {i} {bm:?} -$5 set-aside still hit target"
                    );
                } else if res.set_aside_cents == 0 && res.payments > 1 {
                    let base_left = evaluate_servicing_loan(&loan)
                        .unwrap()
                        .closing_snapshot
                        .payments_left;
                    if res.payments > base_left {
                        assert!(
                            eval_less(0, res.annual_rate_pct, res.payments - 1) > target,
                            "#120 sweep {i} {bm:?} -1 payment still hit target"
                        );
                    } else if res.annual_rate_pct + 0.05 <= 12.0 {
                        assert!(
                            eval_less(0, res.annual_rate_pct + 0.05, res.payments) > target,
                            "#120 sweep {i} {bm:?} +0.05% rate still hit target"
                        );
                    }
                }
            }
        }
    }
}

// ==================== ISSUE #121: SPLIT BETWEEN OWNERS ====================

#[test]
fn issue_121_exact_five_rows_and_nice_to_haves() {
    let loan_100k = |snap: &str, deps: Vec<ServicingDeposit>, fees: Vec<ServicingDatedFee>| {
        evaluate_servicing_loan(&ServicingLoanInput {
            id: "A".into(),
            name: "A".into(),
            start_date: "2026-01-01".into(),
            snapshot_date: snap.into(),
            principal_cents: 10_000_000,
            annual_rate_bps: 1_200,
            annual_rate_pct: Some(12.0),
            term_months: 36,
            billing_model: BillingModel::DailySimpleInterest,
            allocation_strategy: AllocationStrategy::Fifo,
            convention: DayCountConvention::Actual365,
            rounding_mode: RoundingMode::RoundHalfUp,
            deposits: deps,
            fees,
            ..Default::default()
        })
        .unwrap()
    };
    let owners = vec![
        OwnerShareSpec { id: "bank".into(), share_bps: 9_000, from: None, until: None },
        OwnerShareSpec { id: "lender".into(), share_bps: 1_000, from: None, until: None },
    ];
    let p1 = dep("p1", "2026-02-01", 332_143);
    let p2 = dep("p2", "2026-03-01", 332_143);
    let split = |rep| {
        split_between_owners(&SplitBetweenOwnersInput {
            report: Some(rep),
            owners: owners.clone(),
            servicing_fee_annual_pct: Some(1.0),
            ..Default::default()
        })
        .unwrap()
    };

    // Row 0: two payments on time -> $159.88
    assert_eq!(split(loan_100k("2026-03-01", vec![p1.clone(), p2.clone()], vec![])).total_servicing_fee_cents, 15_988);
    // Row 1: $5,000 principal on 02-16 -> $158.10
    assert_eq!(
        split(loan_100k(
            "2026-03-01",
            vec![p1.clone(), dep_apply("x", "2026-02-16", 500_000, "PRINCIPAL"), p2.clone()],
            vec![]
        ))
        .total_servicing_fee_cents,
        15_810
    );
    // Row 2: $25 late fee paid on 02-16 -> $159.88
    assert_eq!(
        split(loan_100k(
            "2026-03-01",
            vec![p1.clone(), dep_apply("x", "2026-02-16", 2_500, "FEES"), p2.clone()],
            vec![late_fee("F", "2026-02-12", 2_500)]
        ))
        .total_servicing_fee_cents,
        15_988
    );
    // Row 3: $30 small payment on 02-16 -> $159.88
    assert_eq!(
        split(loan_100k("2026-03-01", vec![p1.clone(), dep("x", "2026-02-16", 3_000), p2], vec![]))
            .total_servicing_fee_cents,
        15_988
    );
    // Row 4: reversal on 02-05 gives back exact $84.93, both owners at $0.00
    let rep1 = loan_100k("2026-02-01", vec![p1], vec![]);
    let t_int = rep1.deposit_traces[0].allocated_interest_cents;
    let t_prin = rep1.deposit_traces[0].allocated_principal_cents;
    let back = split_between_owners(&SplitBetweenOwnersInput {
        report: Some(rep1.clone()),
        payments: vec![
            OwnerSplitCashFlow {
                deposit_id: "p1".into(),
                effective_date: "2026-02-01".into(),
                fees_cents: 0,
                interest_cents: t_int,
                principal_cents: t_prin,
                principal_before_cents: Some(10_000_000),
                days_in_period: None,
            },
            OwnerSplitCashFlow {
                deposit_id: "p1".into(),
                effective_date: "2026-02-05".into(),
                fees_cents: 0,
                interest_cents: -t_int,
                principal_cents: -t_prin,
                principal_before_cents: Some(10_000_000),
                days_in_period: None,
            },
        ],
        owners: owners.clone(),
        servicing_fee_annual_pct: Some(1.0),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(back.payments[0].servicing_fee_cents, 8_493);
    assert_eq!(back.payments[1].servicing_fee_cents, -8_493);
    assert_eq!(back.total_servicing_fee_cents, 0);
    assert!(back.owner_totals.iter().all(|o| o.total_cents == 0));

    // Re-payment after reversal restores those exact balance-days
    let repay = split_between_owners(&SplitBetweenOwnersInput {
        report: Some(rep1),
        payments: vec![
            OwnerSplitCashFlow {
                deposit_id: "p1".into(),
                effective_date: "2026-02-01".into(),
                fees_cents: 0,
                interest_cents: t_int,
                principal_cents: t_prin,
                principal_before_cents: Some(10_000_000),
                days_in_period: None,
            },
            OwnerSplitCashFlow {
                deposit_id: "p1".into(),
                effective_date: "2026-02-05".into(),
                fees_cents: 0,
                interest_cents: -t_int,
                principal_cents: -t_prin,
                principal_before_cents: Some(10_000_000),
                days_in_period: None,
            },
            OwnerSplitCashFlow {
                deposit_id: "p1_retry".into(),
                effective_date: "2026-02-10".into(),
                fees_cents: 0,
                interest_cents: t_int + 30_000,
                principal_cents: t_prin,
                principal_before_cents: Some(10_000_000),
                days_in_period: None,
            },
        ],
        owners: owners.clone(),
        servicing_fee_annual_pct: Some(1.0),
        ..Default::default()
    })
    .unwrap();
    // 40 days (Jan 1 -> Feb 10) at $100k * 1% / 365 = 10959c
    assert_eq!(repay.total_servicing_fee_cents, 10_959);

    // Nice-to-have: servicingFeeConvention = THIRTY_360 (1/12 monthly = $83.33 on $100k @ 1%)
    let rep_30 = loan_100k("2026-02-01", vec![dep("p1", "2026-02-01", 332_143)], vec![]);
    let sp_30 = split_between_owners(&SplitBetweenOwnersInput {
        report: Some(rep_30),
        owners: owners.clone(),
        servicing_fee_annual_pct: Some(1.0),
        servicing_fee_convention: Some(DayCountConvention::Thirty360),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(sp_30.total_servicing_fee_cents, 8_333);

    // Nice-to-have: lateFeesTo = SERVICER keeps late fees out of owner shares
    let rep_lf = loan_100k(
        "2026-02-16",
        vec![dep("p1", "2026-02-01", 332_143), dep_apply("f1", "2026-02-16", 2_500, "FEES")],
        vec![late_fee("F", "2026-02-12", 2_500)],
    );
    let sp_serv = split_between_owners(&SplitBetweenOwnersInput {
        report: Some(rep_lf),
        owners,
        servicing_fee_annual_pct: Some(1.0),
        late_fees_to: OwnerSplitFeesRecipient::Servicer,
        ..Default::default()
    })
    .unwrap();
    assert_eq!(sp_serv.total_servicer_fees_cents, 2_500);
    assert_eq!(sp_serv.payments[1].servicer_fees_cents, 2_500);
    assert_eq!(sp_serv.payments[1].fees_cents, 2_500);
    assert!(sp_serv.payments[1].shares.iter().all(|s| s.fees_cents == 0));
    assert!(sp_serv.owner_totals.iter().all(|o| o.fees_cents == 0));
}

#[test]
fn issue_121_randomized_whole_loan_strip_parity_all_models() {
    let mut rng = Rng::new(0x0121_2026_CAFE_0003);
    let owners = vec![
        OwnerShareSpec { id: "A".into(), share_bps: 7_500, from: None, until: None },
        OwnerShareSpec { id: "B".into(), share_bps: 2_500, from: None, until: None },
    ];
    for i in 0..100 {
        let principal = rng.range_i64(2_000_000, 15_000_000);
        let pmt = ((principal as f64) * 0.01 / (1.0 - 1.01_f64.powi(-36))).round() as i64;
        let extra_day = rng.range_u32(10, 22);
        let extra_amt = rng.range_i64(100_000, 400_000);
        let is_fee = rng.chance(1, 2);
        for bm in ALL_MODELS {
            let mut l = ServicingLoanInput {
                id: format!("SPL-{i}"),
                name: "S".into(),
                start_date: "2026-01-01".into(),
                snapshot_date: "2026-03-01".into(),
                principal_cents: principal,
                annual_rate_bps: 1_200,
                annual_rate_pct: Some(12.0),
                term_months: 36,
                billing_model: bm,
                allocation_strategy: AllocationStrategy::Fifo,
                convention: DayCountConvention::Actual365,
                rounding_mode: RoundingMode::RoundHalfUp,
                deposits: vec![
                    dep("p1", "2026-02-01", pmt),
                    if is_fee {
                        dep_apply("x", &format!("2026-02-{extra_day:02}"), 2_500, "FEES")
                    } else {
                        dep_apply("x", &format!("2026-02-{extra_day:02}"), extra_amt, "PRINCIPAL")
                    },
                    dep("p2", "2026-03-01", pmt),
                ],
                fees: if is_fee {
                    vec![late_fee("F", "2026-02-08", 2_500)]
                } else {
                    vec![]
                },
                ..Default::default()
            };
            let rep = evaluate_servicing_loan(&l).unwrap();
            let sp = split_between_owners(&SplitBetweenOwnersInput {
                report: Some(rep.clone()),
                owners: owners.clone(),
                servicing_fee_annual_pct: Some(1.0),
                ..Default::default()
            })
            .unwrap();
            // Compare against exact daily balance-days sum across traces
            let start = Ymd::parse("2026-01-01").unwrap();
            let mut prev = start;
            let mut cent_days = 0i128;
            for tr in rep.deposit_traces.iter().filter(|t| t.active && t.applied_as_of_snapshot) {
                let d = Ymd::parse(&tr.effective_date).unwrap();
                cent_days += tr.loan_principal_before_cents as i128 * prev.days_between(d) as i128;
                prev = d;
            }
            let expected = ((cent_days * 10_000 + 365 * 1_000_000 / 2) / (365 * 1_000_000)) as i64;
            assert!(
                (sp.total_servicing_fee_cents - expected).abs() <= 1,
                "#121 sweep {i} {bm:?}: got {} expected {}",
                sp.total_servicing_fee_cents,
                expected
            );
            // Also verify no leakage when lateFeesTo = SERVICER
            l.fees = vec![late_fee("F", "2026-02-08", 2_500)];
            let rep2 = evaluate_servicing_loan(&l).unwrap();
            let sp2 = split_between_owners(&SplitBetweenOwnersInput {
                report: Some(rep2),
                owners: owners.clone(),
                late_fees_to: OwnerSplitFeesRecipient::Servicer,
                ..Default::default()
            })
            .unwrap();
            assert!(sp2.owner_totals.iter().all(|o| o.fees_cents == 0));
        }
    }
}

// ==================== ISSUE #122: APPLY_TO: ['FEES'] ====================

#[test]
fn issue_122_exact_table_and_randomized_sweep_all_models() {
    for bm in ALL_MODELS {
        let make = |snap: &str, deps: Vec<ServicingDeposit>| {
            let mut l = base_loan(bm, snap);
            l.contract_payment_cents = Some(88_849);
            l.fees = vec![late_fee("L1", "2026-02-03", 2_500)];
            l.deposits = deps;
            l
        };
        let fee_only = dep_apply("F1", "2026-02-10", 2_500, "FEES");

        // Nothing paid
        let r0 = evaluate_servicing_loan(&make("2026-02-10", vec![])).unwrap();
        assert_eq!(r0.summary.total_past_due_cents, 88_849);

        // $25.00 applied only to fees: past due MUST stay $888.49
        let l1 = make("2026-02-10", vec![fee_only.clone()]);
        let r1 = evaluate_servicing_loan(&l1).unwrap();
        assert_eq!(r1.summary.total_past_due_cents, 88_849, "#122 {bm:?} after fees-only");
        assert_certified(&l1, &format!("#122.1 {bm:?}"));

        // Then $863.49 on 02-20: stays $25.00 past due, 19 days
        let l2 = make("2026-02-20", vec![fee_only.clone(), dep("B1", "2026-02-20", 86_349)]);
        let r2 = evaluate_servicing_loan(&l2).unwrap();
        assert_eq!(r2.summary.total_past_due_cents, 2_500, "#122 {bm:?} short by fee");
        assert_eq!(r2.highlights.days_past_due, 19, "#122 {bm:?} days past due");
        assert_certified(&l2, &format!("#122.2 {bm:?}"));

        // Or $888.49 on 02-20: March bill stays open in full ($888.49)
        let l3 = make("2026-02-20", vec![fee_only, dep("B1", "2026-02-20", 88_849)]);
        let r3 = evaluate_servicing_loan(&l3).unwrap();
        assert_eq!(r3.bills[1].remaining_due_cents, 88_849, "#122 {bm:?} March still open");
        assert_certified(&l3, &format!("#122.3 {bm:?}"));

        // Contrast: unrestricted $25.00 FIFO payment DOES fill the gap (#48)
        let l_fifo = make("2026-02-10", vec![dep("F1", "2026-02-10", 2_500)]);
        let r_fifo = evaluate_servicing_loan(&l_fifo).unwrap();
        assert_eq!(r_fifo.summary.total_past_due_cents, 86_349, "#122 FIFO contrast {bm:?}");
        assert_certified(&l_fifo, &format!("#122 FIFO {bm:?}"));
    }

    // Randomized sweep across 30/360 and ACTUAL_365
    let mut rng = Rng::new(0x0122_2026_CAFE_0004);
    for i in 0..100 {
        let conv = *rng.pick(&[DayCountConvention::Thirty360, DayCountConvention::Actual365]);
        let principal = rng.range_i64(500_000, 2_500_000);
        let rate_bps = rng.range_i64(600, 2_400);
        let fee_c = rng.range_i64(1_500, 3_900);
        for bm in ALL_MODELS {
            let mut l = ServicingLoanInput {
                id: format!("FEEONLY-{i}"),
                name: "FO".into(),
                start_date: "2026-01-01".into(),
                snapshot_date: "2026-02-10".into(),
                principal_cents: principal,
                annual_rate_bps: rate_bps,
                annual_rate_pct: Some(rate_bps as f64 / 100.0),
                term_months: 12,
                billing_model: bm,
                allocation_strategy: AllocationStrategy::Fifo,
                convention: conv,
                rounding_mode: RoundingMode::RoundHalfUp,
                fees: vec![late_fee("L1", "2026-02-03", fee_c)],
                ..Default::default()
            };
            let before = evaluate_servicing_loan(&l).unwrap().summary.total_past_due_cents;
            l.deposits = vec![dep_apply("F1", "2026-02-10", fee_c, "FEES")];
            let after = evaluate_servicing_loan(&l).unwrap().summary.total_past_due_cents;
            assert_eq!(before, after, "#122 sweep {i} {bm:?} past due moved after fees-only");
            assert_certified(&l, &format!("#122 sweep {i} {bm:?}"));
        }
    }
}

// ==================== ISSUE #123: CERTIFICATE FIXES + BONUS A & B ====================

#[test]
fn issue_123_exact_four_cases_plus_bonus_a_and_b() {
    // 1. MOB $25 late fee, then payment before next due date
    let mut c1 = base_loan(BillingModel::MonthlyOnBalance, "2026-03-10");
    c1.fees = vec![late_fee("F", "2026-02-04", 2_500)];
    c1.deposits = vec![dep("p1", "2026-02-05", 88_849), dep("p2", "2026-02-28", 88_849)];
    assert_certified(&c1, "#123.1");

    // 2. MOB $25 late fee in an IO month
    let mut c2 = base_loan(BillingModel::MonthlyOnBalance, "2026-08-01");
    c2.interest_only_periods = 6;
    c2.fees = vec![late_fee("F", "2026-02-04", 2_500)];
    c2.deposits = vec![
        dep("p1", "2026-02-05", 10_000),
        dep("p2", "2026-03-01", 10_000),
        dep("p3", "2026-04-01", 10_000),
        dep("p4", "2026-05-01", 10_000),
        dep("p5", "2026-06-01", 10_000),
        dep("p6", "2026-07-01", 10_000),
        dep("p7", "2026-08-01", 172_548),
    ];
    assert_certified(&c2, "#123.2");

    // 3. DSI SKIP AT_END whose due date hasn't come yet (last bill $972.62)
    let mut c3 = base_loan(BillingModel::DailySimpleInterest, "2026-03-20");
    c3.deposits = vec![dep("p1", "2026-02-01", 88_849), dep("p2", "2026-03-01", 88_849)];
    c3.changes = vec![ServicingChange::Skip {
        id: "S".into(),
        effective_date: "2026-03-10".into(),
        entered_date: None,
        due_date: "2026-04-01".into(),
        interest: SkipInterestRule::AtEnd,
        extend_term: true,
    }];
    let r3 = evaluate_servicing_loan(&c3).unwrap();
    assert_eq!(r3.bills.last().unwrap().total_due_cents, 97_262, "#123.3 last bill");
    assert_certified(&c3, "#123.3");

    // 4. DSI SKIP AT_END of a payment already made (emits SKIP_ALREADY_PAID, certifies cleanly)
    let mut c4 = base_loan(BillingModel::DailySimpleInterest, "2026-05-01");
    c4.deposits = vec![dep("p1", "2026-02-01", 266_547), dep("p2", "2026-05-01", 88_849)];
    c4.changes = vec![ServicingChange::Skip {
        id: "S".into(),
        effective_date: "2026-03-10".into(),
        entered_date: None,
        due_date: "2026-04-01".into(),
        interest: SkipInterestRule::AtEnd,
        extend_term: true,
    }];
    let r4 = evaluate_servicing_loan(&c4).unwrap();
    assert!(r4.warnings.iter().any(|w| w.code == "SKIP_ALREADY_PAID"));
    assert_certified(&c4, "#123.4");

    // Bonus A: IO + SKIP AT_END across all 3 models (near-payoff doesn't release AT_END before principal)
    for bm in ALL_MODELS {
        let mut ba = base_loan(bm, "2026-06-15");
        ba.interest_only_periods = 3;
        ba.deposits = vec![
            dep("p1", "2026-02-01", 10_000),
            dep("p2", "2026-03-01", 10_000),
            dep("p3", "2026-04-01", 10_000),
        ];
        ba.changes = vec![ServicingChange::Skip {
            id: "S".into(),
            effective_date: "2026-02-15".into(),
            entered_date: None,
            due_date: "2026-03-01".into(),
            interest: SkipInterestRule::AtEnd,
            extend_term: false,
        }];
        assert_certified(&ba, &format!("#123 Bonus A {bm:?}"));
        assert_eq!(pay_listed_open_bills(&ba, "2027-02-01"), 0, "#123 Bonus A closure {bm:?}");
    }

    // Bonus B: AMORTIZED unpaid late fee + future RATE(RECALCULATE) closes cleanly at $0.00
    let mut bb = base_loan(BillingModel::Amortized, "2026-04-15");
    bb.fees = vec![late_fee("L1", "2026-04-05", 2_500)];
    bb.deposits = vec![
        dep("p1", "2026-02-01", 88_849),
        dep("p2", "2026-03-01", 88_849),
        dep("p3", "2026-04-01", 88_849),
    ];
    bb.changes = vec![ServicingChange::Rate {
        id: "R1".into(),
        effective_date: "2026-06-01".into(),
        entered_date: None,
        annual_rate_bps: 1_800,
        annual_rate_pct: None,
        first_due_date: None,
        until: None,
        payment: RateChangePaymentRule::Recalculate,
        ignore_floor: false,
        ignore_cap: false,
    }];
    assert_certified(&bb, "#123 Bonus B");
    assert_eq!(pay_listed_open_bills(&bb, "2027-01-01"), 0, "#123 Bonus B closure");

    // Daily sweep across every day of March with late fee, skip, and IO months
    let mut rng = Rng::new(0x0123_2026_CAFE_0005);
    for day in 1..=31u8 {
        let snap = format!("2026-03-{day:02}");
        for bm in ALL_MODELS {
            let mut l = base_loan(bm, &snap);
            l.interest_only_periods = if rng.chance(1, 2) { 3 } else { 0 };
            l.fees = vec![late_fee("F1", "2026-02-04", 2_500)];
            l.deposits = vec![dep("p1", "2026-02-05", if l.interest_only_periods > 0 { 10_000 } else { 88_849 })];
            l.changes = vec![ServicingChange::Skip {
                id: "S".into(),
                effective_date: "2026-02-20".into(),
                entered_date: None,
                due_date: "2026-04-01".into(),
                interest: *rng.pick(&[
                    SkipInterestRule::AtEnd,
                    SkipInterestRule::NextBill,
                    SkipInterestRule::NextPayments,
                    SkipInterestRule::Waived,
                ]),
                extend_term: false,
            }];
            assert_certified(&l, &format!("#123 daily {snap} {bm:?}"));
        }
    }
}

// ==================== ISSUE #124: LATE_FEE_RULE ====================

#[test]
fn issue_124_exact_three_cases_validation_and_daily_handoff_sweep() {
    for bm in ALL_MODELS {
        let mut base = base_loan(bm, "2026-03-20");
        base.contract_payment_cents = Some(88_849);
        base.late_fee_rule = Some(flat_late_rule(10, 2_500, true));

        // 1. Handoff past grace matches single-piece evaluation
        let mut first = base.clone();
        first.deposits = vec![dep("2026-02-01", "2026-02-01", 88_849)];
        let snap = evaluate_servicing_loan(&first).unwrap().closing_snapshot;

        let mut one_piece = first.clone();
        one_piece.snapshot_date = "2026-04-05".into();
        let r_one = evaluate_servicing_loan(&one_piece).unwrap();

        let mut ho = base.clone();
        ho.start_date = snap.as_of.clone();
        ho.snapshot_date = "2026-04-05".into();
        ho.principal_cents = snap.principal_cents;
        ho.term_months = snap.payments_left;
        ho.opening = Some(snap);
        ho.deposits = vec![];
        let r_ho = evaluate_servicing_loan(&ho).unwrap();
        assert_eq!(r_ho.summary.unpaid_fees_cents, 2_500, "#124.1 {bm:?} fees");
        assert_eq!(r_ho.summary.unpaid_fees_cents, r_one.summary.unpaid_fees_cents);
        assert_eq!(r_ho.summary.total_past_due_cents, r_one.summary.total_past_due_cents);

        // 2. Returned payment after grace re-assesses late fee on return date
        let mut ret = base.clone();
        ret.snapshot_date = "2026-02-20".into();
        ret.deposits = vec![ServicingDeposit {
            id: "r1".into(),
            effective_date: "2026-02-01".into(),
            amount_cents: 88_849,
            active: true,
            returned_date: Some("2026-02-16".into()),
            ..Default::default()
        }];
        let r_ret = evaluate_servicing_loan(&ret).unwrap();
        assert_eq!(r_ret.summary.unpaid_fees_cents, 2_500, "#124.2 {bm:?} unpaid fee");
        assert_eq!(r_ret.late_fees[0].fee_date, "2026-02-16");
        assert_eq!(r_ret.late_fees[0].expected_fee_cents, 2_500);

        // Same-day double return + asKnownOnDate guard
        let mut dbl = base.clone();
        dbl.snapshot_date = "2026-02-20".into();
        dbl.as_known_on_date = Some("2026-02-15".into());
        dbl.deposits = vec![
            ServicingDeposit {
                id: "d1".into(),
                effective_date: "2026-02-01".into(),
                amount_cents: 44_425,
                active: true,
                returned_date: Some("2026-02-16".into()),
                return_entered_date: Some("2026-02-16".into()),
                ..Default::default()
            },
            ServicingDeposit {
                id: "d2".into(),
                effective_date: "2026-02-01".into(),
                amount_cents: 44_424,
                active: true,
                returned_date: Some("2026-02-16".into()),
                return_entered_date: Some("2026-02-16".into()),
                ..Default::default()
            },
        ];
        // As known on 02-15, returns aren't known yet -> no late fee
        assert_eq!(evaluate_servicing_loan(&dbl).unwrap().summary.unpaid_fees_cents, 0);
        // As known on 02-16, both returns are known -> single $25 fee on 02-16
        dbl.as_known_on_date = Some("2026-02-16".into());
        let r_dbl = evaluate_servicing_loan(&dbl).unwrap();
        assert_eq!(r_dbl.summary.unpaid_fees_cents, 2_500);
        assert_eq!(r_dbl.late_fees[0].fee_date, "2026-02-16");

        // 3. Explicit billDueDate attributes a 03-02 fee to February without March NOT_DUE
        let mut bdd = base.clone();
        bdd.snapshot_date = "2026-03-20".into();
        bdd.deposits = vec![dep("p1", "2026-02-12", 88_849), dep("p2", "2026-03-01", 88_849)];
        bdd.fees = vec![ServicingDatedFee {
            id: "F".into(),
            effective_date: "2026-03-02".into(),
            amount_cents: 2_500,
            kind: DatedFeeKind::Late,
            bill_due_date: Some("2026-02-01".into()),
            ..Default::default()
        }];
        let r_bdd = evaluate_servicing_loan(&bdd).unwrap();
        assert_eq!(r_bdd.summary.unpaid_fees_cents, 2_500, "#124.3 {bm:?} single fee");
        assert_eq!(r_bdd.late_fees[0].bill_no, 1);
        assert_eq!(r_bdd.late_fees[0].status, "MATCHES");
        assert!(!r_bdd.late_fees.iter().any(|f| f.status == "NOT_DUE"));
    }

    // Error validations: maxOccurrencesPerPeriod > 1 and invalid billDueDate
    let mut bad_max = base_loan(BillingModel::DailySimpleInterest, "2026-03-20");
    let mut rule = flat_late_rule(10, 2_500, true);
    rule.max_occurrences_per_period = 2;
    bad_max.late_fee_rule = Some(rule);
    assert!(
        evaluate_servicing_loan(&bad_max)
            .unwrap_err()
            .contains("maxOccurrencesPerPeriod"),
        "#124 maxOccurrencesPerPeriod > 1 must fail closed"
    );

    let mut bad_bdd = base_loan(BillingModel::DailySimpleInterest, "2026-03-20");
    bad_bdd.fees = vec![ServicingDatedFee {
        id: "F".into(),
        effective_date: "2026-03-02".into(),
        amount_cents: 2_500,
        kind: DatedFeeKind::Late,
        bill_due_date: Some("2026-02-30".into()),
        ..Default::default()
    }];
    assert!(
        evaluate_servicing_loan(&bad_bdd)
            .unwrap_err()
            .contains("billDueDate"),
        "#124 invalid billDueDate must fail closed"
    );

    // Handoff sweep on every day of March across all 3 models (0c drift vs single-piece)
    for day in 1..=31u8 {
        let ho_day = format!("2026-03-{day:02}");
        for bm in ALL_MODELS {
            let mut l = base_loan(bm, &ho_day);
            l.contract_payment_cents = Some(88_849);
            l.late_fee_rule = Some(flat_late_rule(10, 2_500, true));
            l.deposits = vec![dep("p1", "2026-02-01", 88_849)];
            let snap = evaluate_servicing_loan(&l).unwrap().closing_snapshot;

            let mut full = l.clone();
            full.snapshot_date = "2026-04-20".into();
            let rf = evaluate_servicing_loan(&full).unwrap();

            let mut ho = l.clone();
            ho.start_date = snap.as_of.clone();
            ho.snapshot_date = "2026-04-20".into();
            ho.principal_cents = snap.principal_cents;
            ho.term_months = snap.payments_left;
            ho.opening = Some(snap);
            ho.deposits = vec![];
            let rh = evaluate_servicing_loan(&ho).unwrap();
            assert_eq!(
                rh.summary.payoff_quote_cents, rf.summary.payoff_quote_cents,
                "#124 handoff day {ho_day} {bm:?} payoff mismatch"
            );
            assert_eq!(
                rh.summary.unpaid_fees_cents, rf.summary.unpaid_fees_cents,
                "#124 handoff day {ho_day} {bm:?} unpaid fees mismatch"
            );
        }
    }
}

// ==================== ISSUE #125: LATER FIRST_DUE_DATE ON RATE/TERM ====================

#[test]
fn issue_125_exact_three_examples_scra_warning_and_sweep() {
    for bm in ALL_MODELS {
        // 1a. TERM +12, paid on time, firstDueDate 2026-07-01 -> $347.03 from July, no $0 trailing bills
        let mut t_ok = base_loan(bm, "2026-03-10");
        t_ok.contract_payment_cents = Some(88_849);
        t_ok.deposits = vec![dep("p1", "2026-02-01", 88_849), dep("p2", "2026-03-01", 88_849)];
        t_ok.changes = vec![ServicingChange::Term {
            id: "C".into(),
            effective_date: "2026-03-10".into(),
            entered_date: None,
            add_payments: 12,
            first_due_date: Some("2026-07-01".into()),
            payment: TermChangePaymentRule::Recalculate,
        }];
        let r_tok = evaluate_servicing_loan(&t_ok).unwrap();
        assert_eq!(r_tok.bills[2..5].iter().map(|b| b.total_due_cents).collect::<Vec<_>>(), vec![88_849, 88_849, 88_849]);
        assert_eq!(r_tok.bills[5].total_due_cents, 34_703, "#125.1a {bm:?}");
        assert!(r_tok.bills.iter().all(|b| b.total_due_cents > 0), "#125.1a {bm:?} no $0 trailing bills");
        assert_certified(&t_ok, &format!("#125.1a {bm:?}"));

        // 1b. TERM +12, March missed, firstDueDate 2026-07-01 -> $347.03 from July across all 3 models
        let mut t_miss = t_ok.clone();
        t_miss.deposits = vec![dep("p1", "2026-02-01", 88_849)];
        let r_tmiss = evaluate_servicing_loan(&t_miss).unwrap();
        assert_eq!(r_tmiss.bills[5].total_due_cents, 34_703, "#125.1b {bm:?}");
        assert!(r_tmiss.bills.iter().all(|b| b.total_due_cents > 0));
        assert_certified(&t_miss, &format!("#125.1b {bm:?}"));

        // 2. RATE 18%, paid on time, firstDueDate 2026-07-01 -> Apr-Jun $888.49, then $921.59 (MOB $917.00)
        let mut r_ch = base_loan(bm, "2026-03-10");
        r_ch.contract_payment_cents = Some(88_849);
        r_ch.deposits = vec![dep("p1", "2026-02-01", 88_849), dep("p2", "2026-03-01", 88_849)];
        r_ch.changes = vec![ServicingChange::Rate {
            id: "C".into(),
            effective_date: "2026-03-10".into(),
            entered_date: None,
            annual_rate_bps: 1_800,
            annual_rate_pct: Some(18.0),
            first_due_date: Some("2026-07-01".into()),
            until: None,
            payment: RateChangePaymentRule::Recalculate,
            ignore_floor: false,
            ignore_cap: false,
        }];
        let rr = evaluate_servicing_loan(&r_ch).unwrap();
        assert_eq!(rr.bills[2..5].iter().map(|b| b.total_due_cents).collect::<Vec<_>>(), vec![88_849, 88_849, 88_849], "#125.2 {bm:?} Apr-Jun");
        let expected_july = if bm == BillingModel::MonthlyOnBalance { 91_700 } else { 92_159 };
        assert_eq!(rr.bills[5].total_due_cents, expected_july, "#125.2 {bm:?} July");
        assert!(rr.bills.iter().all(|b| b.total_due_cents > 0));
        assert_certified(&r_ch, &format!("#125.2 {bm:?}"));
    }

    // SCRA REDUCE_BY_INTEREST_SAVED + firstDueDate emits FIRST_DUE_DATE_IGNORED warning
    let mut scra = base_loan(BillingModel::DailySimpleInterest, "2026-03-10");
    scra.contract_payment_cents = Some(88_849);
    scra.deposits = vec![dep("p1", "2026-02-01", 88_849), dep("p2", "2026-03-01", 88_849)];
    scra.changes = vec![ServicingChange::Rate {
        id: "SCRA1".into(),
        effective_date: "2026-03-10".into(),
        entered_date: None,
        annual_rate_bps: 600,
        annual_rate_pct: None,
        first_due_date: Some("2026-07-01".into()),
        until: None,
        payment: RateChangePaymentRule::ReduceByInterestSaved,
        ignore_floor: false,
        ignore_cap: false,
    }];
    let rs = evaluate_servicing_loan(&scra).unwrap();
    assert!(
        rs.warnings.iter().any(|w| w.code == "FIRST_DUE_DATE_IGNORED" && w.id.as_deref() == Some("SCRA1")),
        "#125 SCRA FIRST_DUE_DATE_IGNORED warning missing: {:?}",
        rs.warnings
    );

    // 200 randomized RATE/TERM loans with firstDueDate 2..=5 bills later
    let mut rng = Rng::new(0x0125_2026_CAFE_0006);
    for i in 0..200 {
        let bm = *rng.pick(&ALL_MODELS);
        let principal = rng.range_i64(500_000, 3_000_000);
        let rate_bps = rng.range_i64(600, 1_800);
        let term = rng.range_u32(12, 24);
        let pmt = level_pmt_cents(principal, rate_bps as f64 / 120_000.0, term);
        let gap = rng.range_u32(2, 5);
        let missed = rng.chance(1, 2);
        let is_rate = rng.chance(1, 2);
        let new_rate_bps = rng.range_i64(400, 2_200);
        let add_p = rng.range_u32(3, 12);
        let fd = add_months_iso(2026, 4, 1, gap as i32 - 1);
        let mut deps = vec![dep("p1", "2026-02-01", pmt)];
        if !missed {
            deps.push(dep("p2", "2026-03-01", pmt));
        }
        let change = if is_rate {
            ServicingChange::Rate {
                id: "C".into(),
                effective_date: "2026-03-10".into(),
                entered_date: None,
                annual_rate_bps: new_rate_bps,
                annual_rate_pct: None,
                first_due_date: Some(fd.clone()),
                until: None,
                payment: RateChangePaymentRule::Recalculate,
                ignore_floor: false,
                ignore_cap: false,
            }
        } else {
            ServicingChange::Term {
                id: "C".into(),
                effective_date: "2026-03-10".into(),
                entered_date: None,
                add_payments: add_p,
                first_due_date: Some(fd.clone()),
                payment: TermChangePaymentRule::Recalculate,
            }
        };
        let loan = ServicingLoanInput {
            id: format!("FD-{i}"),
            name: "FD".into(),
            start_date: "2026-01-01".into(),
            snapshot_date: "2026-03-10".into(),
            principal_cents: principal,
            annual_rate_bps: rate_bps,
            annual_rate_pct: Some(rate_bps as f64 / 100.0),
            term_months: term,
            contract_payment_cents: Some(pmt),
            billing_model: bm,
            allocation_strategy: AllocationStrategy::Fifo,
            convention: DayCountConvention::Thirty360,
            rounding_mode: RoundingMode::RoundHalfUp,
            deposits: deps,
            changes: vec![change],
            ..Default::default()
        };
        let rep = evaluate_servicing_loan(&loan).unwrap();
        let fd_idx = rep.bills.iter().position(|b| b.due_date == fd).unwrap();
        // Bills between snapshot and firstDueDate keep old contractual payment
        for b in &rep.bills[2..fd_idx] {
            assert_eq!(b.total_due_cents, pmt, "#125 sweep {i} {bm:?} bill {} changed early", b.bill_no);
        }
        assert!(rep.bills.iter().all(|b| b.total_due_cents > 0), "#125 sweep {i} {bm:?} zero trailing bill");
        assert_certified(&loan, &format!("#125 sweep {i} {bm:?}"));
    }
}
