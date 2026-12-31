//! Comprehensive regression suite for GitHub Issues #139, #140, #141, #142, #143,
//! and the v0.10.0 subset of #145 (Small #1, #4, #9, #10, #14, #15, #17; Missing #1;
//! Nice-to-have #4 payment-deferral recipe).

use twinpencils_core::calendar::DayCountConvention;
use twinpencils_core::date::Ymd;
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{
    evaluate_servicing_loan, AllocationStrategy, BillingModel, DatedFeeKind, LateFeeCalcMode,
    PartialMonthRule, PaymentFrequency, RateChangePaymentRule, ServicingBalanceMod,
    ServicingChange, ServicingDatedFee, ServicingDeposit, ServicingDueDateOverride,
    ServicingFeeItem, ServicingLateFeeCalculation, ServicingLateFeeRule, ServicingLoanInput,
    SetAsideDueOn, TermChangePaymentRule,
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

fn dep_apply(id: &str, eff: &str, cents: i64, apply_to: &[&str]) -> ServicingDeposit {
    ServicingDeposit {
        id: id.into(),
        effective_date: eff.into(),
        amount_cents: cents,
        active: true,
        apply_to: apply_to.iter().map(|s| (*s).to_string()).collect(),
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

fn assert_open_bills_close(input: &ServicingLoanInput, ctx: &str) {
    let rep = evaluate_servicing_loan(input).unwrap_or_else(|e| panic!("{ctx}: eval failed: {e}"));
    let open: Vec<_> = rep.bills.iter().filter(|b| b.remaining_due_cents > 0).collect();
    if open.is_empty() {
        return;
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
    let extra_overpay =
        end.summary.unallocated_overpayment_cents - rep.summary.unallocated_overpayment_cents;
    assert_eq!(
        end.summary.payoff_quote_cents, 0,
        "{ctx}: open bills leave payoff={}¢ on {end_day}",
        end.summary.payoff_quote_cents
    );
    assert_eq!(
        extra_overpay, 0,
        "{ctx}: open bills overpay by {extra_overpay}¢ on {end_day}"
    );
}

fn pay_every_bill_as_billed(base: &ServicingLoanInput) -> (Vec<ServicingDeposit>, Vec<i64>) {
    let mut probe = base.clone();
    probe.snapshot_date = base.start_date.clone();
    probe.deposits = Vec::new();
    let due_dates: Vec<String> = evaluate_servicing_loan(&probe)
        .unwrap()
        .bills
        .into_iter()
        .map(|b| b.due_date)
        .collect();
    let mut deposits: Vec<ServicingDeposit> = Vec::new();
    let mut amounts: Vec<i64> = Vec::new();
    for (i, d) in due_dates.iter().enumerate() {
        let mut step = base.clone();
        step.snapshot_date = d.clone();
        step.deposits = deposits.clone();
        let r = evaluate_servicing_loan(&step).unwrap();
        let amt = if i + 1 == due_dates.len() {
            r.summary.payoff_quote_cents
        } else {
            r.bills[i].remaining_due_cents
        };
        deposits.push(dep(&format!("p{}", i + 1), d, amt));
        amounts.push(amt);
    }
    (deposits, amounts)
}

// =========================================================================
// ISSUE #139: TILA per-term fees, financeCharge & kind classification
// =========================================================================

#[test]
fn issue_139_tila_per_term_fees_exact_table_and_classification() {
    let fees_default: Vec<ServicingFeeItem> = (1..=12)
        .map(|p| ServicingFeeItem {
            period: p,
            fee_cents: 2_500,
            label: "Monthly service charge".into(),
            ..Default::default()
        })
        .collect();

    for &bm in &ALL_MODELS {
        for &on_top in &[true, false] {
            let mut l = base_loan(bm, "2026-01-01");
            l.per_term_fees = fees_default.clone();
            l.fees_count_toward_delinquency = on_top;
            let (deps, amts) = pay_every_bill_as_billed(&l);
            l.snapshot_date = "2027-01-01".into();
            l.deposits = deps;

            let rep = evaluate_servicing_loan(&l).unwrap();
            let (exp_total, exp_fc, exp_apr, exp_first, exp_last) = if on_top {
                (1_096_186, 96_186, 17.3035, 91_349, 91_347)
            } else if bm == BillingModel::Amortized {
                (1_096_186, 96_186, 16.9078, 88_849, 118_847)
            } else {
                (1_097_892, 97_892, 17.1783, 88_849, 120_553)
            };

            assert_eq!(rep.tila.total_of_payments_cents, exp_total, "{bm:?} on_top={on_top}");
            assert_eq!(rep.tila.finance_charge_cents, exp_fc, "{bm:?} on_top={on_top}");
            assert!(
                (rep.tila.annual_percentage_rate_pct - exp_apr).abs() <= 0.001,
                "{bm:?} on_top={on_top}: APR {} vs {exp_apr}",
                rep.tila.annual_percentage_rate_pct
            );
            assert_eq!(rep.tila.payment_schedule[0].payment_amount_cents, exp_first);
            assert_eq!(rep.tila.payment_schedule[11].payment_amount_cents, exp_last);
            let tila_amts: Vec<i64> = rep
                .tila
                .payment_schedule
                .iter()
                .map(|r| r.payment_amount_cents)
                .collect();
            assert_eq!(tila_amts, amts, "{bm:?} on_top={on_top} schedule vs actual deposits");
            assert!(
                rep.warnings
                    .iter()
                    .any(|w| w.code == "PER_TERM_FEE_FINANCE_CHARGE_ASSUMED"),
                "{bm:?} on_top={on_top} should warn PER_TERM_FEE_FINANCE_CHARGE_ASSUMED"
            );
            let fee_sum: i64 = rep.tila.payment_schedule.iter().map(|r| r.fees_cents).sum();
            assert_eq!(fee_sum, 30_000, "{bm:?} on_top={on_top} fees sum");
            assert_certified(&l, &format!("#139 {bm:?} on_top={on_top}"));
        }
    }

    // Explicit financeCharge: true suppresses warning and includes even with "Late" label.
    let mut fc_true = base_loan(BillingModel::DailySimpleInterest, "2026-01-01");
    fc_true.per_term_fees = (1..=12)
        .map(|p| ServicingFeeItem {
            period: p,
            fee_cents: 2_500,
            label: "Late-labeled service fee".into(),
            finance_charge: Some(true),
            kind: Some(DatedFeeKind::Other),
        })
        .collect();
    fc_true.fees_count_toward_delinquency = true;
    let r_fc_true = evaluate_servicing_loan(&fc_true).unwrap();
    assert_eq!(r_fc_true.tila.finance_charge_cents, 96_186);
    assert!(
        !r_fc_true
            .warnings
            .iter()
            .any(|w| w.code == "PER_TERM_FEE_FINANCE_CHARGE_ASSUMED")
    );

    // Explicit financeCharge: false suppresses warning and excludes non-late fee from TILA.
    let mut fc_false = base_loan(BillingModel::DailySimpleInterest, "2026-01-01");
    fc_false.per_term_fees = (1..=12)
        .map(|p| ServicingFeeItem {
            period: p,
            fee_cents: 2_500,
            label: "Optional non-FC fee".into(),
            finance_charge: Some(false),
            kind: Some(DatedFeeKind::Other),
        })
        .collect();
    let r_fc_false = evaluate_servicing_loan(&fc_false).unwrap();
    assert_eq!(r_fc_false.tila.finance_charge_cents, 66_186);
    assert_eq!(r_fc_false.tila.total_of_payments_cents, 1_066_186);
    assert!(
        !r_fc_false
            .warnings
            .iter()
            .any(|w| w.code == "PER_TERM_FEE_FINANCE_CHARGE_ASSUMED")
    );

    // kind: Some(Late) without "late" in label is excluded from TILA (no warning) AND anti-pyramiding!
    let mut late_kind = base_loan(BillingModel::Amortized, "2026-03-20");
    late_kind.per_term_fees = vec![ServicingFeeItem {
        period: 1,
        fee_cents: 2_500,
        label: "Delinquency charge".into(),
        finance_charge: None,
        kind: Some(DatedFeeKind::Late),
    }];
    late_kind.fees_count_toward_delinquency = true;
    late_kind.deposits = vec![dep("p1", "2026-02-01", 88_849)];
    late_kind.late_fee_rule = Some(ServicingLateFeeRule {
        grace_days: 5,
        extend_grace_to_business_day: false,
        calculation: ServicingLateFeeCalculation {
            mode: LateFeeCalcMode::FlatCents,
            flat_cents: Some(1_500),
            ..Default::default()
        },
        max_occurrences_per_period: 1,
        anti_pyramiding: true,
        apply_to_loan: false,
        assess_on_skipped: false,
        assess_while_suspended: false,
        holiday_calendar: None,
        custom_holidays: Vec::new(),
    });
    let r_late = evaluate_servicing_loan(&late_kind).unwrap();
    assert_eq!(r_late.tila.finance_charge_cents, 66_186);
    assert!(
        !r_late
            .warnings
            .iter()
            .any(|w| w.code == "PER_TERM_FEE_FINANCE_CHARGE_ASSUMED")
    );
    if let Some(b1_check) = r_late.late_fees.iter().find(|c| c.bill_no == 1) {
        assert_eq!(b1_check.expected_fee_cents, 0, "anti-pyramiding excludes kind=Late fee");
    }
    let b2_check = r_late
        .late_fees
        .iter()
        .find(|c| c.bill_no == 2)
        .expect("bill 2 late fee check present");
    assert_eq!(b2_check.expected_fee_cents, 1_500, "bill 2 is genuinely unpaid");

    // kind: Some(Other) WITH "late" in label is treated as non-late (included in TILA + warned).
    let mut other_with_late_label = base_loan(BillingModel::DailySimpleInterest, "2026-01-01");
    other_with_late_label.per_term_fees = vec![ServicingFeeItem {
        period: 1,
        fee_cents: 2_500,
        label: "Late-stage servicing fee".into(),
        finance_charge: None,
        kind: Some(DatedFeeKind::Other),
    }];
    other_with_late_label.fees_count_toward_delinquency = true;
    let r_other = evaluate_servicing_loan(&other_with_late_label).unwrap();
    assert!(
        r_other.tila.payment_schedule[0].fees_cents == 2_500,
        "kind=Other overrides 'late' label heuristic"
    );
    assert!(
        r_other
            .warnings
            .iter()
            .any(|w| w.code == "PER_TERM_FEE_FINANCE_CHARGE_ASSUMED")
    );

    // Randomized 120-loan sweep across frequencies, IO, balloon, origination fee, partial/all fees.
    let mut rng = Rng::new(0x0139_1390_0001);
    let freqs = [
        PaymentFrequency::Weekly,
        PaymentFrequency::BiWeekly,
        PaymentFrequency::SemiMonthly,
        PaymentFrequency::Monthly,
    ];
    for i in 0..120usize {
        let bm = ALL_MODELS[i % 3];
        let freq = freqs[rng.range_u32(0, 3) as usize];
        let term = rng.range_u32(12, 24);
        let principal = rng.range_i64(200_000, 2_000_000);
        let rate_bps = rng.range_i64(400, 2400);
        let on_top = rng.chance(1, 2);
        let io = if rng.chance(1, 4) { rng.range_u32(1, 3) } else { 0 };
        let balloon = if io == 0 && rng.chance(1, 4) {
            Some((principal / 4) / 100 * 100)
        } else {
            None
        };
        let orig_fee = if rng.chance(1, 3) { rng.range_i64(5_000, 30_000) } else { 0 };
        let every_period = rng.chance(1, 2);
        let fee_amt = rng.range_i64(500, 4_000);
        let mut ptf = Vec::new();
        for p in 1..=term {
            if every_period || rng.chance(1, 3) {
                ptf.push(ServicingFeeItem {
                    period: p,
                    fee_cents: fee_amt,
                    label: "Service charge".into(),
                    finance_charge: Some(true),
                    kind: Some(DatedFeeKind::Other),
                });
            }
        }
        if ptf.is_empty() {
            ptf.push(ServicingFeeItem {
                period: 1,
                fee_cents: fee_amt,
                label: "Service charge".into(),
                finance_charge: Some(true),
                kind: Some(DatedFeeKind::Other),
            });
        }
        let mut l = ServicingLoanInput {
            id: format!("I139R-{i}"),
            name: "L".into(),
            start_date: "2026-01-01".into(),
            snapshot_date: "2026-01-01".into(),
            principal_cents: principal,
            annual_rate_bps: rate_bps,
            annual_rate_pct: Some(rate_bps as f64 / 100.0),
            term_months: term,
            billing_model: bm,
            payment_frequency: freq,
            interest_only_periods: io,
            balloon_payment_cents: balloon,
            origination_fee_cents: orig_fee,
            per_term_fees: ptf,
            fees_count_toward_delinquency: on_top,
            allocation_strategy: AllocationStrategy::Fifo,
            convention: DayCountConvention::Thirty360,
            rounding_mode: RoundingMode::RoundHalfUp,
            ..Default::default()
        };
        let (deps, amts) = pay_every_bill_as_billed(&l);
        l.snapshot_date = deps.last().unwrap().effective_date.clone();
        l.deposits = deps;
        let rep = evaluate_servicing_loan(&l).unwrap();
        let tila_amts: Vec<i64> = rep
            .tila
            .payment_schedule
            .iter()
            .map(|r| r.payment_amount_cents)
            .collect();
        assert_eq!(
            tila_amts, amts,
            "I139R-{i} ({bm:?}/{freq:?}/on_top={on_top}/io={io}/balloon={balloon:?}) mismatch"
        );
        assert_eq!(
            rep.tila.total_of_payments_cents,
            amts.iter().sum::<i64>(),
            "I139R-{i} totalOfPaymentsCents"
        );
    }
}

// =========================================================================
// ISSUE #140: Bill interest/principal split parity with deposit traces
// =========================================================================

#[test]
fn issue_140_bill_interest_principal_split_exact_table_and_random_sweep() {
    let on = |days: &[&str], last: Option<ServicingDeposit>| {
        let mut v: Vec<ServicingDeposit> = days
            .iter()
            .enumerate()
            .map(|(i, d)| dep(&format!("p{}", i + 1), d, 88_849))
            .collect();
        if let Some(d) = last {
            v.push(d);
        }
        v
    };

    let cases: Vec<(&str, Vec<ServicingDeposit>, Option<&str>)> = vec![
        (
            "A. paid off 2026-05-16",
            on(&["2026-02-01", "2026-03-01", "2026-04-01", "2026-05-01"], None),
            Some("2026-05-16"),
        ),
        (
            "B. last bill paid when due",
            on(
                &[
                    "2026-02-01",
                    "2026-03-01",
                    "2026-04-01",
                    "2026-05-01",
                    "2026-06-01",
                    "2026-07-01",
                    "2026-08-01",
                    "2026-09-01",
                    "2026-10-01",
                    "2026-11-01",
                    "2026-12-01",
                ],
                None,
            ),
            Some("2027-01-01"),
        ),
        (
            "C. double payment 2026-04-01",
            on(
                &["2026-02-01", "2026-03-01"],
                Some(dep("double", "2026-04-01", 2 * 88_849)),
            ),
            None,
        ),
        (
            "D. bill paid 10 days late",
            on(&["2026-02-01", "2026-03-01", "2026-04-11"], None),
            None,
        ),
    ];

    for (name, base_deps, payoff_day) in cases {
        for &bm in &ALL_MODELS {
            let snap = payoff_day.unwrap_or("2026-04-11");
            let mut l = base_loan(bm, snap);
            l.deposits = base_deps.clone();
            if let Some(pd) = payoff_day {
                let po = evaluate_servicing_loan(&l).unwrap().summary.payoff_quote_cents;
                l.deposits.push(dep("payoff", pd, po));
            }
            let rep = evaluate_servicing_loan(&l).unwrap();
            let bills_int: i64 = rep.bills.iter().map(|b| b.paid_interest_cents).sum();
            let bills_tot: i64 = rep.bills.iter().map(|b| b.total_paid_cents).sum();
            assert_eq!(
                bills_int, rep.summary.total_paid_interest_cents,
                "#140 {name} {bm:?}: bills paidInterest vs summary"
            );
            assert_eq!(
                bills_tot, rep.summary.total_paid_cents,
                "#140 {name} {bm:?}: bills totalPaid vs summary"
            );
            let last = rep.deposit_traces.last().unwrap();
            let ba_int: i64 = last.bill_allocations.iter().map(|a| a.allocated_interest_cents).sum();
            let ba_prin: i64 = last.bill_allocations.iter().map(|a| a.allocated_principal_cents).sum();
            assert_eq!(ba_int, last.allocated_interest_cents, "#140 {name} {bm:?}: last ba int");
            assert_eq!(ba_prin, last.allocated_principal_cents, "#140 {name} {bm:?}: last ba prin");
            assert_certified(&l, &format!("#140 {name} {bm:?}"));
        }
    }

    // Tamper check: mutating a bill's interest/principal split must fail INV_BILL_CONSERVATION.
    let mut tamper_loan = base_loan(BillingModel::DailySimpleInterest, "2026-04-11");
    tamper_loan.deposits = vec![
        dep("p1", "2026-02-01", 88_849),
        dep("p2", "2026-03-01", 88_849),
        dep("p3", "2026-04-11", 88_849),
    ];
    let mut tampered = evaluate_servicing_loan(&tamper_loan).unwrap();
    tampered.bills[0].paid_interest_cents += 100;
    tampered.bills[0].paid_principal_cents -= 100;
    let cert = verify_servicing_report_invariants(&tamper_loan, &tampered).unwrap();
    let bill_inv = cert
        .invariants
        .iter()
        .find(|v| v.id == "INV_BILL_CONSERVATION")
        .expect("INV_BILL_CONSERVATION present");
    assert!(!bill_inv.passed, "Tampered bill interest/principal split must fail INV_BILL_CONSERVATION");

    // Randomized 180-loan sweep across all 3 models & THIRTY_360/ACTUAL_365.
    let mut rng = Rng::new(0x0140_1400_0002);
    for i in 0..180usize {
        let bm = ALL_MODELS[i % 3];
        let conv = if i % 2 == 0 {
            DayCountConvention::Thirty360
        } else {
            DayCountConvention::Actual365
        };
        let mode = i % 5; // 0=on time, 1=early/late, 2=double, 3=early payoff, 4=paid to end
        let term = rng.range_u32(12, 24);
        let principal = rng.range_i64(300_000, 1_500_000);
        let rate_bps = rng.range_i64(500, 2000);
        let mut l = ServicingLoanInput {
            id: format!("I140R-{i}"),
            name: "L".into(),
            start_date: "2026-01-01".into(),
            snapshot_date: "2026-01-01".into(),
            principal_cents: principal,
            annual_rate_bps: rate_bps,
            annual_rate_pct: Some(rate_bps as f64 / 100.0),
            term_months: term,
            billing_model: bm,
            convention: conv,
            allocation_strategy: AllocationStrategy::Fifo,
            rounding_mode: RoundingMode::RoundHalfUp,
            ..Default::default()
        };
        let sched = evaluate_servicing_loan(&l).unwrap();
        let bill_amt = sched.bills[0].total_due_cents;
        let due_dates: Vec<String> = sched.bills.iter().map(|b| b.due_date.clone()).collect();
        let mut deps = Vec::new();
        let snap = match mode {
            0 => {
                let n = rng.range_u32(2, term - 1) as usize;
                for (k, d) in due_dates.iter().take(n).enumerate() {
                    deps.push(dep(&format!("p{}", k + 1), d, bill_amt));
                }
                due_dates[n - 1].clone()
            }
            1 => {
                let n = rng.range_u32(3, term - 1) as usize;
                for (k, d) in due_dates.iter().take(n).enumerate() {
                    let y = Ymd::parse(d).unwrap();
                    let shifted = y.add_days(rng.range_i64(-5, 12));
                    deps.push(dep(&format!("p{}", k + 1), &shifted.to_iso(), bill_amt));
                }
                let last_eff = deps.last().unwrap().effective_date.clone();
                if last_eff > due_dates[n - 1] {
                    last_eff
                } else {
                    due_dates[n - 1].clone()
                }
            }
            2 => {
                let n = rng.range_u32(3, term - 2) as usize;
                for (k, d) in due_dates.iter().take(n - 1).enumerate() {
                    deps.push(dep(&format!("p{}", k + 1), d, bill_amt));
                }
                deps.push(dep("dbl", &due_dates[n - 1], bill_amt * 2));
                due_dates[n - 1].clone()
            }
            3 => {
                let n = rng.range_u32(2, term - 2) as usize;
                for (k, d) in due_dates.iter().take(n).enumerate() {
                    deps.push(dep(&format!("p{}", k + 1), d, bill_amt));
                }
                let po_day = Ymd::parse(&due_dates[n - 1]).unwrap().add_days(rng.range_i64(1, 20)).to_iso();
                l.snapshot_date = po_day.clone();
                l.deposits = deps.clone();
                let po = evaluate_servicing_loan(&l).unwrap().summary.payoff_quote_cents;
                deps.push(dep("po", &po_day, po));
                po_day
            }
            _ => {
                for (k, d) in due_dates.iter().take(term as usize - 1).enumerate() {
                    deps.push(dep(&format!("p{}", k + 1), d, bill_amt));
                }
                let po_day = due_dates.last().unwrap().clone();
                l.snapshot_date = po_day.clone();
                l.deposits = deps.clone();
                let po = evaluate_servicing_loan(&l).unwrap().summary.payoff_quote_cents;
                deps.push(dep("po", &po_day, po));
                po_day
            }
        };
        l.snapshot_date = snap;
        l.deposits = deps;
        let rep = evaluate_servicing_loan(&l).unwrap();
        let bills_int: i64 = rep.bills.iter().map(|b| b.paid_interest_cents).sum();
        assert_eq!(
            bills_int, rep.summary.total_paid_interest_cents,
            "I140R-{i} mode={mode} {bm:?}/{conv:?}: bills_int={bills_int} != summary={}",
            rep.summary.total_paid_interest_cents
        );
        assert_certified(&l, &format!("I140R-{i} mode={mode} {bm:?}/{conv:?}"));
    }
}

// =========================================================================
// ISSUE #141: Post-maturity part & applyTo payments across all models
// =========================================================================

#[test]
fn issue_141_after_last_due_date_part_and_apply_to_payments_all_models() {
    let paid11: Vec<ServicingDeposit> = (0..11)
        .map(|i| dep(&format!("p{}", i + 1), &format!("2026-{:02}-01", i + 2), 88_849))
        .collect();

    for &bm in &ALL_MODELS {
        let mut l0 = base_loan(bm, "2027-07-01");
        l0.deposits = paid11.clone();
        assert_eq!(evaluate_servicing_loan(&l0).unwrap().summary.payoff_quote_cents, 94_125);

        for (label, apply_to, exp_0701, exp_0901) in [
            ("regular", &[][..], 44_125, 45_008),
            ("principal", &["PRINCIPAL"][..], 44_125, 44_884),
            ("interest", &["INTEREST"][..], 87_967, 89_726),
        ] {
            let mut l = base_loan(bm, "2027-07-01");
            l.deposits = paid11.clone();
            l.deposits.push(if apply_to.is_empty() {
                dep("x", "2027-07-01", 50_000)
            } else {
                dep_apply("x", "2027-07-01", 50_000, apply_to)
            });
            let r1 = evaluate_servicing_loan(&l).unwrap();
            assert_eq!(r1.summary.payoff_quote_cents, exp_0701, "#141 {bm:?} {label} 07-01");
            assert_certified(&l, &format!("#141 {bm:?} {label} 07-01"));

            l.snapshot_date = "2027-09-01".into();
            let r2 = evaluate_servicing_loan(&l).unwrap();
            assert_eq!(r2.summary.payoff_quote_cents, exp_0901, "#141 {bm:?} {label} 09-01");
            assert_certified(&l, &format!("#141 {bm:?} {label} 09-01"));
        }

        // Large applyTo: ['INTEREST'] ($2,000 > payoff $941.25) after last due date settles interest & leaves principal intact!
        let mut l_big = base_loan(bm, "2027-07-01");
        l_big.deposits = paid11.clone();
        l_big.deposits.push(dep_apply("x", "2027-07-01", 200_000, &["INTEREST"]));
        let r_big = evaluate_servicing_loan(&l_big).unwrap();
        assert_eq!(r_big.summary.payoff_quote_cents, 87_967, "#141 big interest-only {bm:?}");
        assert_eq!(r_big.summary.remaining_principal_cents, 87_967);
        assert_certified(&l_big, &format!("#141 big interest-only {bm:?}"));
    }

    // Randomized 180-loan sweep across DSI, MOB WHOLE, MOB BY_DAYS, AMORTIZED.
    let mut rng = Rng::new(0x0141_1410_0003);
    for i in 0..180usize {
        let term = rng.range_u32(12, 36);
        let principal = rng.range_i64(400_000, 1_500_000);
        let rate_bps = rng.range_i64(500, 1800);
        let unpaid_count = rng.range_u32(1, 3);
        let days_after = rng.range_i64(1, 400);
        let apply_kind = i % 3; // 0=regular, 1=PRINCIPAL, 2=INTEREST

        let probe = ServicingLoanInput {
            id: format!("I141R-{i}"),
            name: "L".into(),
            start_date: "2026-01-01".into(),
            snapshot_date: "2026-01-01".into(),
            principal_cents: principal,
            annual_rate_bps: rate_bps,
            annual_rate_pct: Some(rate_bps as f64 / 100.0),
            term_months: term,
            billing_model: BillingModel::DailySimpleInterest,
            convention: DayCountConvention::Thirty360,
            rounding_mode: RoundingMode::RoundHalfUp,
            ..Default::default()
        };
        let p_rep = evaluate_servicing_loan(&probe).unwrap();
        let bill_amt = p_rep.bills[0].total_due_cents;
        let last_due = Ymd::parse(&p_rep.bills.last().unwrap().due_date).unwrap();
        let pay_day = last_due.add_days(days_after).to_iso();
        let paid_count = term.saturating_sub(unpaid_count) as usize;
        let base_deps: Vec<ServicingDeposit> = p_rep
            .bills
            .iter()
            .take(paid_count)
            .enumerate()
            .map(|(k, b)| dep(&format!("p{}", k + 1), &b.due_date, bill_amt))
            .collect();

        let (bm, pm) = match i % 4 {
            0 => (BillingModel::DailySimpleInterest, PartialMonthRule::Whole),
            1 => (BillingModel::MonthlyOnBalance, PartialMonthRule::Whole),
            2 => (BillingModel::MonthlyOnBalance, PartialMonthRule::ByDays),
            _ => (BillingModel::Amortized, PartialMonthRule::Whole),
        };
        let mut before = probe.clone();
        before.billing_model = bm;
        before.partial_months = pm;
        before.snapshot_date = pay_day.clone();
        before.deposits = base_deps.clone();
        let r_before = evaluate_servicing_loan(&before).unwrap();
        let po_before = r_before.summary.payoff_quote_cents;
        if po_before <= 100 {
            continue;
        }
        let pay_amt = rng.range_i64(50, po_before - 50);
        let mut after = before.clone();
        after.deposits.push(match apply_kind {
            0 => dep("part", &pay_day, pay_amt),
            1 => dep_apply("part", &pay_day, pay_amt, &["PRINCIPAL"]),
            _ => dep_apply("part", &pay_day, pay_amt, &["INTEREST"]),
        });
        let r_after = evaluate_servicing_loan(&after).unwrap();
        let applied = r_after.deposit_traces.last().unwrap().net_applied_cents;
        assert_eq!(
            po_before - r_after.summary.payoff_quote_cents,
            applied,
            "I141R-{i} ({bm:?}/{pm:?}/kind={apply_kind}) payoff drop != applied"
        );
        assert_certified(&after, &format!("I141R-{i} ({bm:?}/{pm:?}/kind={apply_kind})"));

        // On 30/360 with all prior bills paid when due, all 3 models agree (within 1¢ rounding on random rates).
        if unpaid_count == 1 {
            let mut payoffs = Vec::new();
            for &m in &ALL_MODELS {
                let mut l_m = after.clone();
                l_m.billing_model = m;
                l_m.partial_months = PartialMonthRule::Whole;
                payoffs.push(evaluate_servicing_loan(&l_m).unwrap().summary.payoff_quote_cents);
            }
            assert!(
                (payoffs[0] - payoffs[1]).abs() <= 1 && (payoffs[0] - payoffs[2]).abs() <= 1,
                "I141R-{i} 30/360 parity mismatch (unpaid_count=1): {payoffs:?}"
            );
        }
    }
}

// =========================================================================
// ISSUE #142: applyTo ignored on payoff/near-payoff & MOB late near-payoff
// =========================================================================

#[test]
fn issue_142_large_apply_to_and_late_payment_near_payoff_boundaries() {
    let paid3: Vec<ServicingDeposit> = ["2026-02-01", "2026-03-01", "2026-04-01"]
        .iter()
        .enumerate()
        .map(|(i, d)| dep(&format!("p{i}"), d, 88_849))
        .collect();

    // Table 1: applyTo: ['INTEREST'] $7,000 vs $8,000 identical on all 3 models.
    for &bm in &ALL_MODELS {
        let mut results = Vec::new();
        for &amt in &[700_000i64, 800_000] {
            let mut l = base_loan(bm, "2026-04-16");
            l.deposits = paid3.clone();
            l.deposits.push(dep_apply("x", "2026-04-16", amt, &["INTEREST"]));
            let po1 = evaluate_servicing_loan(&l).unwrap().summary.payoff_quote_cents;
            l.snapshot_date = "2026-08-01".into();
            let po2 = evaluate_servicing_loan(&l).unwrap().summary.payoff_quote_cents;
            assert_certified(&l, &format!("#142 T1 {bm:?} amt={amt}"));
            results.push((po1, po2));
        }
        assert_eq!(results[0], results[1], "#142 T1 {bm:?} 7k vs 8k must match");
        if bm == BillingModel::Amortized {
            assert_eq!(results[0], (726_326, 748_057));
        } else if bm == BillingModel::MonthlyOnBalance {
            assert_eq!(results[0], (761_080, 783_913));
        } else {
            assert_eq!(results[0], (761_080, 787_718));
        }

        // Other restricted applyTo slices must never pay excluded buckets or close loan.
        for slice in [
            &["FEES"][..],
            &["FEES", "INTEREST"][..],
            &["FEES", "PRINCIPAL"][..],
            &["INTEREST", "PRINCIPAL"][..],
        ] {
            let mut l = base_loan(bm, "2026-04-16");
            l.deposits = paid3.clone();
            l.fees = vec![ServicingDatedFee {
                id: "f1".into(),
                effective_date: "2026-04-05".into(),
                amount_cents: 2_500,
                kind: DatedFeeKind::Other,
                ..Default::default()
            }];
            l.deposits.push(dep_apply("big", "2026-04-16", 900_000, slice));
            let rep = evaluate_servicing_loan(&l).unwrap();
            assert!(!rep.highlights.is_paid_in_full, "#142 {bm:?} {slice:?} must not close loan");
            if !slice.contains(&"FEES") {
                assert_eq!(rep.summary.unpaid_fees_cents, 2_500, "#142 {bm:?} {slice:?} fees untouched");
            }
            if !slice.contains(&"PRINCIPAL") {
                assert!(rep.summary.remaining_principal_cents > 0, "#142 {bm:?} {slice:?} prin untouched");
            }
            if !slice.contains(&"INTEREST") {
                assert_eq!(rep.deposit_traces.last().unwrap().allocated_interest_cents, 0);
            }
            assert_certified(&l, &format!("#142 slice {bm:?} {slice:?}"));
        }
    }

    // Table 2: 10 missed bills then $9,999.99 / $10,000.00 / $5,000+$5,000 on MOB (WHOLE & BY_DAYS).
    for (pm, exps) in [
        // #149: $8,884.90 settles overdue bills; the rest pays the December bill ($21.15 on $2,115.10 left).
        (PartialMonthRule::Whole, [102_116i64, 102_115, 102_115]),
        (PartialMonthRule::ByDays, [106_059i64, 106_058, 106_058]),
    ] {
        for (amts, exp) in [
            (&[999_999i64][..], exps[0]),
            (&[1_000_000i64][..], exps[1]),
            (&[500_000i64, 500_000i64][..], exps[2]),
        ] {
            let mut l = base_loan(BillingModel::MonthlyOnBalance, "2026-12-01");
            l.partial_months = pm;
            l.deposits = amts
                .iter()
                .enumerate()
                .map(|(i, &a)| dep(&format!("x{i}"), "2026-11-16", a))
                .collect();
            let po = evaluate_servicing_loan(&l).unwrap().summary.payoff_quote_cents;
            assert_eq!(po, exp, "#142 T2 MOB {pm:?} {amts:?}");
            assert_certified(&l, &format!("#142 T2 MOB {pm:?} {amts:?}"));
        }
    }

    // Randomized 120-loan sweep.
    let mut rng = Rng::new(0x0142_1420_0004);
    for i in 0..120usize {
        let term = rng.range_u32(12, 24);
        let principal = rng.range_i64(400_000, 1_500_000);
        let rate_bps = rng.range_i64(600, 2000);
        let bm = ALL_MODELS[i % 3];
        let paid_m = rng.range_u32(1, 3) as usize;
        let base = ServicingLoanInput {
            id: format!("I142R-{i}"),
            name: "L".into(),
            start_date: "2026-01-01".into(),
            snapshot_date: "2026-01-01".into(),
            principal_cents: principal,
            annual_rate_bps: rate_bps,
            annual_rate_pct: Some(rate_bps as f64 / 100.0),
            term_months: term,
            billing_model: bm,
            convention: DayCountConvention::Thirty360,
            rounding_mode: RoundingMode::RoundHalfUp,
            ..Default::default()
        };
        let sched = evaluate_servicing_loan(&base).unwrap();
        let bill_amt = sched.bills[0].total_due_cents;
        let paid_deps: Vec<ServicingDeposit> = sched
            .bills
            .iter()
            .take(paid_m)
            .enumerate()
            .map(|(k, b)| dep(&format!("p{}", k + 1), &b.due_date, bill_amt))
            .collect();
        let mid_day = Ymd::parse(&sched.bills[paid_m - 1].due_date)
            .unwrap()
            .add_days(15)
            .to_iso();
        let later_day = Ymd::parse(&sched.bills[(paid_m + 2).min(term as usize - 1)].due_date)
            .unwrap()
            .to_iso();

        // applyTo: ['INTEREST'] below principal vs above payoff gives identical loan.
        let mut l_lo = base.clone();
        l_lo.snapshot_date = later_day.clone();
        l_lo.deposits = paid_deps.clone();
        l_lo.deposits.push(dep_apply("x", &mid_day, principal / 2, &["INTEREST"]));
        let mut l_hi = base.clone();
        l_hi.snapshot_date = later_day.clone();
        l_hi.deposits = paid_deps.clone();
        l_hi.deposits.push(dep_apply("x", &mid_day, principal * 2, &["INTEREST"]));
        assert_eq!(
            evaluate_servicing_loan(&l_lo).unwrap().summary.payoff_quote_cents,
            evaluate_servicing_loan(&l_hi).unwrap().summary.payoff_quote_cents,
            "I142R-{i} ({bm:?}) interest-only lo vs hi"
        );

        // One large payment vs two halves on DSI & MOB (WHOLE & BY_DAYS) after missed bills.
        if bm != BillingModel::Amortized {
            let late_idx = (term as usize - 2).min(paid_m + 5);
            let late_day = Ymd::parse(&sched.bills[late_idx].due_date)
                .unwrap()
                .add_days(-10)
                .to_iso();
            let check_day = sched.bills[late_idx].due_date.clone();
            let pm = if i % 2 == 0 { PartialMonthRule::Whole } else { PartialMonthRule::ByDays };
            let mut l1 = base.clone();
            l1.partial_months = if bm == BillingModel::MonthlyOnBalance { pm } else { PartialMonthRule::Whole };
            l1.snapshot_date = check_day.clone();
            l1.deposits = vec![dep("one", &late_day, principal)];
            let mut l2 = l1.clone();
            let half = principal / 2;
            l2.deposits = vec![
                dep("h1", &late_day, half),
                dep("h2", &late_day, principal - half),
            ];
            assert_eq!(
                evaluate_servicing_loan(&l1).unwrap().summary.payoff_quote_cents,
                evaluate_servicing_loan(&l2).unwrap().summary.payoff_quote_cents,
                "I142R-{i} ({bm:?}/{pm:?}) one vs two halves"
            );
            assert_open_bills_close(&l1, &format!("I142R-{i} ({bm:?}/{pm:?}) open bills close"));
            assert_certified(&l1, &format!("I142R-{i} ({bm:?}/{pm:?})"));
        }
    }
}

// =========================================================================
// ISSUE #143: MOB BY_DAYS firstDueDate & semi-monthly certificate
// =========================================================================

#[test]
fn issue_143_mob_by_days_first_due_date_and_semimonthly_cert() {
    for (start, first_due, exp_b1_int, exp_fc) in [
        ("2026-01-10", "2026-02-15", 11_667, 68_046),
        ("2026-01-01", "2026-02-15", 14_667, 71_391),
        ("2026-01-15", "2026-02-01", 5_333, 60_978),
    ] {
        let mut l = base_loan(BillingModel::MonthlyOnBalance, first_due);
        l.start_date = start.into();
        l.partial_months = PartialMonthRule::ByDays;
        l.first_due_date = Some(first_due.into());
        let r = evaluate_servicing_loan(&l).unwrap();
        assert_eq!(r.bills[0].scheduled_interest_cents, exp_b1_int, "#143 {start}->{first_due} b1 int");
        assert_eq!(r.tila.finance_charge_cents, exp_fc, "#143 {start}->{first_due} FC");
        assert_certified(&l, &format!("#143 {start}->{first_due}"));

        // Matches dueDateOverrides for bill 1.
        let mut l_ovr = base_loan(BillingModel::MonthlyOnBalance, first_due);
        l_ovr.start_date = start.into();
        l_ovr.partial_months = PartialMonthRule::ByDays;
        l_ovr.due_date_overrides = vec![ServicingDueDateOverride {
            period: 1,
            due_date: first_due.into(),
            reason: String::new(),
        }];
        let r_ovr = evaluate_servicing_loan(&l_ovr).unwrap();
        assert_eq!(r.bills[0].scheduled_interest_cents, r_ovr.bills[0].scheduled_interest_cents);
        assert_eq!(r.summary.payoff_quote_cents, r_ovr.summary.payoff_quote_cents);

        // Matches DSI with contractPaymentCents = 88_849 on 30/360.
        let mut l_dsi = l.clone();
        l_dsi.billing_model = BillingModel::DailySimpleInterest;
        l_dsi.partial_months = PartialMonthRule::Whole;
        l_dsi.contract_payment_cents = Some(88_849);
        let r_dsi = evaluate_servicing_loan(&l_dsi).unwrap();
        assert_eq!(r.bills[0].scheduled_interest_cents, r_dsi.bills[0].scheduled_interest_cents);
        assert_eq!(r.bills[11].total_due_cents, r_dsi.bills[11].total_due_cents);
    }

    // Payoff monotonic 2026-02-14 -> 2026-02-15.
    let mut l_prev = base_loan(BillingModel::MonthlyOnBalance, "2026-02-14");
    l_prev.start_date = "2026-01-10".into();
    l_prev.partial_months = PartialMonthRule::ByDays;
    l_prev.first_due_date = Some("2026-02-15".into());
    let po_14 = evaluate_servicing_loan(&l_prev).unwrap().summary.payoff_quote_cents;
    l_prev.snapshot_date = "2026-02-15".into();
    let po_15 = evaluate_servicing_loan(&l_prev).unwrap().summary.payoff_quote_cents;
    assert_eq!((po_14, po_15), (1_011_333, 1_011_667));

    // All 12 semi-monthly combinations pass CERTIFIED with 3 paid bills.
    for pair in [[1u8, 15], [5, 20], [15, 30]] {
        for start in ["2026-01-01", "2026-01-05", "2026-01-10", "2026-01-15"] {
            let mut l = base_loan(BillingModel::MonthlyOnBalance, "2026-03-15");
            l.start_date = start.into();
            l.payment_frequency = PaymentFrequency::SemiMonthly;
            l.due_days = Some(pair);
            l.partial_months = PartialMonthRule::ByDays;
            let sched = evaluate_servicing_loan(&l).unwrap();
            let b_amt = sched.bills[0].total_due_cents;
            l.deposits = sched
                .bills
                .iter()
                .take(3)
                .enumerate()
                .map(|(k, b)| dep(&format!("d{k}"), &b.due_date, b_amt))
                .collect();
            l.snapshot_date = sched.bills[2].due_date.clone();
            assert_certified(&l, &format!("#143 SM pair={pair:?} start={start}"));
        }
    }

    // 6-date closingSnapshot -> opening handoff matches one-piece evaluation to the cent.
    let handoff_dates = [
        "2026-01-20",
        "2026-02-01",
        "2026-02-14",
        "2026-02-15",
        "2026-03-01",
        "2026-04-01",
    ];
    let mut one_piece = base_loan(BillingModel::MonthlyOnBalance, "2026-05-01");
    one_piece.start_date = "2026-01-10".into();
    one_piece.partial_months = PartialMonthRule::ByDays;
    one_piece.first_due_date = Some("2026-02-15".into());
    let op_rep = evaluate_servicing_loan(&one_piece).unwrap();
    for hd in handoff_dates {
        let mut p1 = one_piece.clone();
        p1.snapshot_date = hd.into();
        let r1 = evaluate_servicing_loan(&p1).unwrap();
        let mut p2 = one_piece.clone();
        p2.start_date = hd.into();
        p2.first_due_date = None;
        p2.deposits = Vec::new();
        p2.opening = Some(r1.closing_snapshot);
        let r2 = evaluate_servicing_loan(&p2).unwrap();
        assert_eq!(
            r2.summary.payoff_quote_cents, op_rep.summary.payoff_quote_cents,
            "#143 handoff on {hd} payoff mismatch"
        );
        assert_certified(&p2, &format!("#143 handoff on {hd}"));
    }

    // Sweep start days & first due dates 5..=80 days later on 30/360: DSI parity & non-decreasing payoff.
    for start_day in [1u8, 5, 10, 15, 20, 28] {
        let start = Ymd { year: 2026, month: 1, day: start_day };
        for offset in (5i64..=80).step_by(5) {
            let first_due = start.add_days(offset).to_iso();
            let mut l_mob = base_loan(BillingModel::MonthlyOnBalance, &first_due);
            l_mob.start_date = start.to_iso();
            l_mob.partial_months = PartialMonthRule::ByDays;
            l_mob.first_due_date = Some(first_due.clone());
            l_mob.contract_payment_cents = Some(88_849);
            let mut l_dsi = l_mob.clone();
            l_dsi.billing_model = BillingModel::DailySimpleInterest;
            l_dsi.partial_months = PartialMonthRule::Whole;
            let rm = evaluate_servicing_loan(&l_mob).unwrap();
            let rd = evaluate_servicing_loan(&l_dsi).unwrap();
            assert_eq!(
                rm.bills[0].scheduled_interest_cents,
                rd.bills[0].scheduled_interest_cents,
                "#143 sweep start={start:?} first_due={first_due}"
            );
            let day_before = Ymd::parse(&first_due).unwrap().add_days(-1).to_iso();
            let mut l_prev = l_mob.clone();
            l_prev.snapshot_date = day_before;
            let po_prev = evaluate_servicing_loan(&l_prev).unwrap().summary.payoff_quote_cents;
            assert!(
                rm.summary.payoff_quote_cents >= po_prev,
                "#143 payoff fell overnight start={start:?} first_due={first_due}: {po_prev} -> {}",
                rm.summary.payoff_quote_cents
            );
        }
    }
}

// =========================================================================
// ISSUE #145: v0.10.0 Small #1, #4, #9, #10, #14, #15, #17 & Deferral recipe
// =========================================================================

#[test]
fn issue_145_v0_10_0_small_fixes_and_payment_deferral_recipe() {
    let paid3: Vec<ServicingDeposit> = ["2026-02-01", "2026-03-01", "2026-04-01"]
        .iter()
        .enumerate()
        .map(|(i, d)| dep(&format!("p{i}"), d, 88_849))
        .collect();

    // Small #1: MOB fee-only $25 payment on 2026-04-16 lowers payoff from $7,673.85 to $7,648.85 (not $7,686.91).
    let mut s1 = base_loan(BillingModel::MonthlyOnBalance, "2026-04-16");
    s1.deposits = paid3.clone();
    s1.fees = vec![ServicingDatedFee {
        id: "f".into(),
        effective_date: "2026-04-03".into(),
        amount_cents: 2_500,
        kind: DatedFeeKind::Other,
        ..Default::default()
    }];
    let before = evaluate_servicing_loan(&s1).unwrap().summary.payoff_quote_cents;
    s1.deposits.push(dep_apply("x", "2026-04-16", 2_500, &["FEES"]));
    let after = evaluate_servicing_loan(&s1).unwrap().summary.payoff_quote_cents;
    assert_eq!((before, after), (767_385, 764_885), "#145 Small #1");
    assert_certified(&s1, "#145 Small #1");

    // Small #4: AMORTIZED payment $1.00 short of payoff stays CERTIFIED across all follow-up dates.
    for snap in ["2026-04-16", "2026-04-20", "2026-05-01"] {
        let mut s4 = base_loan(BillingModel::Amortized, snap);
        s4.deposits = paid3.clone();
        s4.deposits.push(dep("x", "2026-04-16", 764_785));
        assert_certified(&s4, &format!("#145 Small #4 on {snap}"));
        assert_open_bills_close(&s4, &format!("#145 Small #4 on {snap}"));
    }

    // Small #17: Post-payoff $500 advance + $200 payment in AMORTIZED stays CERTIFIED on 2026-05-16.
    let mut s17 = base_loan(BillingModel::Amortized, "2026-03-01");
    s17.deposits = vec![paid3[0].clone()];
    let po_mar = evaluate_servicing_loan(&s17).unwrap().summary.payoff_quote_cents;
    s17.snapshot_date = "2026-05-16".into();
    s17.deposits.push(dep("po", "2026-03-01", po_mar));
    s17.deposits.push(dep("y", "2026-05-01", 20_000));
    s17.balance_modifications = vec![ServicingBalanceMod {
        id: "a".into(),
        effective_date: "2026-04-01".into(),
        amount_cents: 50_000,
        ..Default::default()
    }];
    assert_certified(&s17, "#145 Small #17");
    assert_open_bills_close(&s17, "#145 Small #17");

    // Small #9: RATE_CLAMPED_TO_FLOOR and RATE_CLAMPED_TO_CAP warnings.
    let mut s9_floor = base_loan(BillingModel::Amortized, "2026-04-01");
    s9_floor.deposits = paid3.clone();
    s9_floor.rate_floor_bps = Some(800);
    s9_floor.changes = vec![ServicingChange::Rate {
        id: "c".into(),
        effective_date: "2026-04-01".into(),
        entered_date: None,
        annual_rate_bps: 600,
        annual_rate_pct: Some(6.0),
        until: None,
        payment: RateChangePaymentRule::Keep,
        first_due_date: None,
        ignore_floor: false,
        ignore_cap: false,
    }];
    let r9f = evaluate_servicing_loan(&s9_floor).unwrap();
    assert!(
        r9f.warnings.iter().any(|w| w.code == "RATE_CLAMPED_TO_FLOOR"),
        "#145 Small #9 floor warning"
    );
    let mut s9_cap = base_loan(BillingModel::Amortized, "2026-04-01");
    s9_cap.deposits = paid3.clone();
    s9_cap.rate_cap_bps = Some(1400);
    s9_cap.changes = vec![ServicingChange::Rate {
        id: "c".into(),
        effective_date: "2026-04-01".into(),
        entered_date: None,
        annual_rate_bps: 1800,
        annual_rate_pct: Some(18.0),
        until: None,
        payment: RateChangePaymentRule::Keep,
        first_due_date: None,
        ignore_floor: false,
        ignore_cap: false,
    }];
    let r9c = evaluate_servicing_loan(&s9_cap).unwrap();
    assert!(
        r9c.warnings.iter().any(|w| w.code == "RATE_CLAMPED_TO_CAP"),
        "#145 Small #9 cap warning"
    );

    // Small #10: OPENING_RATE_OVERRIDES_CONTRACT_RATE warning.
    let mut s10_p1 = base_loan(BillingModel::Amortized, "2026-04-01");
    s10_p1.deposits = paid3.clone();
    let snap10 = evaluate_servicing_loan(&s10_p1).unwrap().closing_snapshot;
    let mut s10_p2 = base_loan(BillingModel::Amortized, "2026-04-01");
    s10_p2.start_date = "2026-04-01".into();
    s10_p2.annual_rate_bps = 900;
    s10_p2.annual_rate_pct = Some(9.0);
    s10_p2.term_months = 9;
    s10_p2.opening = Some(snap10);
    let r10 = evaluate_servicing_loan(&s10_p2).unwrap();
    assert!(
        r10.warnings
            .iter()
            .any(|w| w.code == "OPENING_RATE_OVERRIDES_CONTRACT_RATE"),
        "#145 Small #10 opening rate warning"
    );

    // Small #14: AMORTIZED 2 missed bills + unpaid $15 fee + TERM RECALCULATE on 2026-03-15.
    for snap in ["2026-03-15", "2026-03-16"] {
        let mut s14 = base_loan(BillingModel::Amortized, snap);
        s14.fees = vec![ServicingDatedFee {
            id: "f".into(),
            effective_date: "2026-02-18".into(),
            amount_cents: 1_500,
            kind: DatedFeeKind::Late,
            ..Default::default()
        }];
        s14.changes = vec![ServicingChange::Term {
            id: "t".into(),
            effective_date: "2026-03-15".into(),
            entered_date: None,
            add_payments: 6,
            payment: TermChangePaymentRule::Recalculate,
            first_due_date: None,
        }];
        assert_certified(&s14, &format!("#145 Small #14 on {snap}"));
        assert_open_bills_close(&s14, &format!("#145 Small #14 on {snap}"));
    }

    // Small #15: AMORTIZED -$3,000 balance modification on 2026-12-10 trims scheduled principal sum to $7,000.
    let mut s15 = base_loan(BillingModel::Amortized, "2026-12-15");
    s15.balance_modifications = vec![ServicingBalanceMod {
        id: "a".into(),
        effective_date: "2026-12-10".into(),
        amount_cents: -300_000,
        ..Default::default()
    }];
    let r15 = evaluate_servicing_loan(&s15).unwrap();
    let sched_prin: i64 = r15.bills.iter().map(|b| b.scheduled_principal_cents).sum();
    assert_eq!(sched_prin, 700_000, "#145 Small #15 scheduled principal sum");
    assert_certified(&s15, "#145 Small #15");

    // Nice-to-have #4: Payment deferral recipe (SET_ASIDE missed bill P+I + RE_AGE moveMissedToEnd: false).
    // On the missed bill's due date (2026-03-01), all 3 models keep payoff unchanged, keep later bills at
    // $888.49, put $1,776.96 on the final bill, certify, and close open bills cleanly at $0.00.
    // On 2026-03-15 (14 days later), all 3 models stay CERTIFIED, keep later bills at $888.49, and close at $0.00.
    for (defer_date, check_exact_payoff, dsi_last, mob_last, amort_last) in [
        ("2026-03-01", true, 177_696i64, 177_696i64, 177_696i64),
        ("2026-03-15", false, 178_103i64, 178_104i64, 178_104i64),
    ] {
        for &bm in &ALL_MODELS {
            let mut base = base_loan(bm, defer_date);
            base.deposits = vec![dep("p1", "2026-02-01", 88_849)];
            let pre = evaluate_servicing_loan(&base).unwrap();
            let missed = &pre.bills[1]; // due 2026-03-01
            let mut deferred = base.clone();
            deferred.changes = vec![
                ServicingChange::SetAside {
                    id: "defer_sa".into(),
                    effective_date: defer_date.into(),
                    entered_date: None,
                    principal_cents: missed.scheduled_principal_cents,
                    interest_cents: missed.scheduled_interest_cents,
                    due_on: SetAsideDueOn::LastBill,
                    reason: "Hardship payment deferral".into(),
                },
                ServicingChange::ReAge {
                    id: "defer_ra".into(),
                    effective_date: defer_date.into(),
                    entered_date: None,
                    move_missed_to_end: false,
                    reason: "Hardship payment deferral".into(),
                },
            ];
            let post = evaluate_servicing_loan(&deferred).unwrap();
            if check_exact_payoff {
                assert_eq!(
                    post.summary.payoff_quote_cents, pre.summary.payoff_quote_cents,
                    "Deferral recipe {bm:?} {defer_date}: payoff must not move"
                );
            }
            for b in &post.bills[2..11] {
                assert_eq!(
                    b.total_due_cents, 88_849,
                    "Deferral recipe {bm:?} {defer_date}: bill {} stays 88849",
                    b.bill_no
                );
            }
            let exp_last = match bm {
                BillingModel::DailySimpleInterest => dsi_last,
                BillingModel::MonthlyOnBalance => mob_last,
                BillingModel::Amortized => amort_last,
            };
            assert_eq!(
                post.bills[11].total_due_cents, exp_last,
                "Deferral recipe {bm:?} {defer_date}: final bill"
            );
            assert_certified(&deferred, &format!("Deferral recipe {bm:?} {defer_date}"));
            assert_open_bills_close(&deferred, &format!("Deferral recipe {bm:?} {defer_date}"));
        }
    }
}
