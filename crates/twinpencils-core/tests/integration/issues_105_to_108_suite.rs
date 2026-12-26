//! Regression suite for GitHub issues #105, #106, #107, and #108 (`v0.4.0`).
//!
//! Covers:
//! - #105: `RECALCULATE` even final bill across all 6 root causes (already-paid future bills,
//!   mid-period rate change / odd period / `ACTUAL_365`, `TERM` on due date, future temp-rate `until`,
//!   `balanceModifications` after a change, mid-period handoff), skipped/IO preservation, and
//!   randomized 3-model x 5-change x 4-history sweep on both `THIRTY_360` and `ACTUAL_365`.
//! - #106: Temporary rate overrides permanent rate until `until` (both orders, same-day tie,
//!   all 5 permanent positions vs independent day-by-day sum, every-day handoff across `[te, tu)`,
//!   permanent `RATE RECALCULATE` deferred to `until`, and `MODIFY` truncation).
//! - #107: `MONTHLY_ON_BALANCE` consistency across bills, payoff quotes, deposit traces, and
//!   opening balances for mid-period rate changes (`WHOLE` vs `BY_DAYS`), all 3 `ACCRUAL_SUSPEND` /
//!   `ACCRUAL_RESUME` cases, combined rate + suspend under `WHOLE`, 36-month phantom-bill test,
//!   and randomized consistency sweep.
//! - #108: Open bills paid as listed close at exact `$0.00` owed and `$0.00` extra overpayment across
//!   all 4 repro histories, maturity day, all 3 models, skipped-payment loans, randomized 9-history
//!   sweep, and `ProofCertificate` tamper killers (`INV_SCHEDULE_CONSERVATION` & `INV_BILL_CONSERVATION`).

use twinpencils_core::calendar::DayCountConvention;
use twinpencils_core::date::Ymd;
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::rounding::{round_rational, RoundingMode};
use twinpencils_core::servicing::{
    evaluate_servicing_loan, AllocationStrategy, BillingModel, PartialMonthRule,
    RateChangePaymentRule, ServicingBalanceMod, ServicingChange, ServicingDeposit,
    ServicingLoanInput, SkipInterestRule, TermChangePaymentRule,
};

struct Rng(u64);
impl Rng {
    fn from_env(seed_tag: u64) -> Self {
        let base = std::env::var("TWINPENCILS_PROP_SEED")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(0x0105_0106_0107_0108);
        Self(base ^ seed_tag.wrapping_mul(0x9E37_79B9_7F4A_7C15))
    }
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn range_u32(&mut self, lo: u32, hi: u32) -> u32 {
        lo + (self.next_u64() as u32 % (hi - lo + 1))
    }
    fn range_i64(&mut self, lo: i64, hi: i64) -> i64 {
        lo + (self.next_u64() % ((hi - lo + 1) as u64)) as i64
    }
}

fn prop_scale() -> usize {
    std::env::var("TWINPENCILS_PROP_SCALE")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(1)
}

fn due_month(n: usize) -> String {
    Ymd::new(2026, 1, 1).unwrap().add_months(n as i32, Some(1)).to_iso()
}

fn dep(id: &str, eff: &str, amount_cents: i64) -> ServicingDeposit {
    ServicingDeposit {
        id: id.into(),
        effective_date: eff.into(),
        amount_cents,
        active: true,
        ..Default::default()
    }
}

fn dep_prin(id: &str, eff: &str, amount_cents: i64) -> ServicingDeposit {
    ServicingDeposit {
        id: id.into(),
        effective_date: eff.into(),
        amount_cents,
        apply_to: vec!["PRINCIPAL".into()],
        active: true,
        ..Default::default()
    }
}

fn rate_ch(id: &str, eff: &str, pct: f64, until: Option<&str>, payment: RateChangePaymentRule) -> ServicingChange {
    ServicingChange::Rate {
        id: id.into(),
        effective_date: eff.into(),
        entered_date: None,
        annual_rate_bps: (pct * 100.0).round() as i64,
        annual_rate_pct: Some(pct),
        until: until.map(|s| s.to_string()),
        payment,
        first_due_date: None,
        ignore_floor: false,
        ignore_cap: false,
    }
}

fn term_ch(id: &str, eff: &str, add_payments: u32, payment: TermChangePaymentRule) -> ServicingChange {
    ServicingChange::Term {
        id: id.into(),
        effective_date: eff.into(),
        entered_date: None,
        add_payments,
        payment,
        first_due_date: None,
    }
}

fn base_10k(model: BillingModel) -> ServicingLoanInput {
    ServicingLoanInput {
        id: "A".into(),
        name: "A".into(),
        start_date: "2026-01-01".into(),
        snapshot_date: "2026-05-01".into(),
        principal_cents: 1_000_000,
        annual_rate_bps: 1200,
        annual_rate_pct: Some(12.0),
        term_months: 12,
        contract_payment_cents: Some(88_849),
        billing_model: model,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfUp,
        ..Default::default()
    }
}

fn assert_open_bills_close_at_zero(label: &str, loan: &ServicingLoanInput) {
    let rep = evaluate_servicing_loan(loan)
        .unwrap_or_else(|e| panic!("{}: evaluate failed: {}", label, e));
    let open: Vec<_> = rep
        .bills
        .iter()
        .filter(|b| b.remaining_due_cents > 0)
        .collect();
    if open.is_empty() {
        assert_eq!(rep.summary.payoff_quote_cents, 0, "{}: no open bills but payoff > 0", label);
        return;
    }
    let last_due = open
        .iter()
        .map(|b| b.due_date.as_str())
        .max()
        .unwrap()
        .max(loan.snapshot_date.as_str())
        .to_string();
    let mut replay = loan.clone();
    replay.snapshot_date = last_due;
    replay
        .deposits
        .retain(|d| d.effective_date.as_str() <= loan.snapshot_date.as_str());
    replay
        .balance_modifications
        .retain(|bm| bm.effective_date.as_str() <= loan.snapshot_date.as_str());
    for b in &open {
        let pay_d = if b.due_date < loan.snapshot_date {
            loan.snapshot_date.clone()
        } else {
            b.due_date.clone()
        };
        replay.deposits.push(dep(&format!("CLOSE-{}", b.bill_no), &pay_d, b.remaining_due_cents));
    }
    let end = evaluate_servicing_loan(&replay)
        .unwrap_or_else(|e| panic!("{}: close replay failed: {}", label, e));
    assert_eq!(
        end.summary.payoff_quote_cents, 0,
        "{}: payoff after paying open bills = {}¢ (expected 0)",
        label, end.summary.payoff_quote_cents
    );
    assert_eq!(
        end.summary.unallocated_overpayment_cents,
        rep.summary.unallocated_overpayment_cents,
        "{}: extra overpayment after paying open bills = {}¢ (expected 0)",
        label,
        end.summary.unallocated_overpayment_cents - rep.summary.unallocated_overpayment_cents
    );
}

fn assert_certified(label: &str, loan: &ServicingLoanInput) {
    let cert = certify_servicing_loan(loan)
        .unwrap_or_else(|e| panic!("{}: certify failed: {}", label, e));
    assert_eq!(
        cert.status,
        "CERTIFIED",
        "{}: cert failed: {:?}",
        label,
        cert.invariants.iter().filter(|i| !i.passed).collect::<Vec<_>>()
    );
}

// ==================== ISSUE #105 ====================

#[test]
fn issue_105_exact_four_table_cases() {
    let cases: Vec<(&str, ServicingChange, Option<&str>, Vec<i64>)> = vec![
        (
            "1. 6% from 04-16",
            rate_ch("C", "2026-04-16", 6.0, None, RateChangePaymentRule::Recalculate),
            None,
            vec![86908, 86908, 86908, 86908, 86908, 86908, 86908, 86908, 86910],
        ),
        (
            "2. 6% from 04-16, May paid 04-05",
            rate_ch("C", "2026-04-16", 6.0, None, RateChangePaymentRule::Recalculate),
            Some("2026-04-05"),
            vec![0, 86588, 86588, 86588, 86588, 86588, 86588, 86588, 86591],
        ),
        (
            "3. +12 from 04-10, May paid 04-05",
            term_ch("C", "2026-04-10", 12, TermChangePaymentRule::Recalculate),
            Some("2026-04-05"),
            {
                let mut v = vec![0, 0, 32234];
                v.extend(std::iter::repeat_n(40267, 17));
                v.push(40268);
                v
            },
        ),
        (
            "4. +12 from 04-01",
            term_ch("C", "2026-04-01", 12, TermChangePaymentRule::Recalculate),
            None,
            {
                let mut v = vec![40361; 20];
                v.push(40352);
                v
            },
        ),
    ];

    for (name, change, early, expected) in cases {
        let mut deposits = vec![
            dep("p1", &due_month(1), 88_849),
            dep("p2", &due_month(2), 88_849),
            dep("p3", &due_month(3), 88_849),
        ];
        if let Some(e) = early {
            deposits.push(dep("pe", e, 88_849));
        }
        let mut asked = Vec::new();
        let mut n = 4usize;
        loop {
            let mut l = base_10k(BillingModel::DailySimpleInterest);
            l.snapshot_date = due_month(n);
            l.changes = vec![change.clone()];
            l.deposits = deposits.clone();
            let rep = evaluate_servicing_loan(&l).unwrap();
            assert_certified(&format!("{} @ m{}", name, n), &l);
            let due = rep.bills[n - 1].remaining_due_cents;
            asked.push(due);
            if due > 0 {
                deposits.push(dep(&format!("p{}", n), &due_month(n), due));
            }
            if n == rep.bills.len() {
                break;
            }
            n += 1;
        }
        assert_eq!(asked, expected, "case {}", name);

        let mut final_loan = base_10k(BillingModel::DailySimpleInterest);
        final_loan.snapshot_date = due_month(n);
        final_loan.changes = vec![change];
        final_loan.deposits = deposits;
        let final_rep = evaluate_servicing_loan(&final_loan).unwrap();
        assert_eq!(final_rep.summary.payoff_quote_cents, 0, "{} final payoff", name);
        assert_eq!(final_rep.summary.unallocated_overpayment_cents, 0, "{} final overpay", name);
        assert_certified(&format!("{} final", name), &final_loan);
    }
}

#[test]
fn issue_105_temp_rate_future_until_balance_mod_and_mid_period_handoff() {
    // 1. Temporary rate 6% from 04-01 until 07-01 viewed on 04-01 must include return to 12% ($882.01, not $959.75)
    let mut t_apr = base_10k(BillingModel::DailySimpleInterest);
    t_apr.snapshot_date = "2026-04-01".into();
    t_apr.deposits = vec![
        dep("1", "2026-02-01", 88_849),
        dep("2", "2026-03-01", 88_849),
        dep("3", "2026-04-01", 88_849),
    ];
    t_apr.changes = vec![rate_ch("T", "2026-04-01", 6.0, Some("2026-07-01"), RateChangePaymentRule::Recalculate)];
    let r_apr = evaluate_servicing_loan(&t_apr).unwrap();
    assert_eq!(r_apr.bills.last().unwrap().total_due_cents, 88_201);
    assert_certified("temp rate viewed on 04-01", &t_apr);
    assert_open_bills_close_at_zero("temp rate viewed on 04-01", &t_apr);

    let mut t_jul = t_apr.clone();
    t_jul.snapshot_date = "2026-07-01".into();
    t_jul.deposits.extend([
        dep("4", "2026-05-01", r_apr.bills[3].remaining_due_cents),
        dep("5", "2026-06-01", r_apr.bills[4].remaining_due_cents),
        dep("6", "2026-07-01", r_apr.bills[5].remaining_due_cents),
    ]);
    let r_jul = evaluate_servicing_loan(&t_jul).unwrap();
    assert_eq!(r_jul.bills.last().unwrap().total_due_cents, 88_201);

    // 2. Balance modification (+$1,000 on 03-16) after RATE 6% on 02-01 across all 3 models & both payment modes
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        for fixed_pmt in [Some(88_849), None] {
            let mut bm = base_10k(model);
            bm.contract_payment_cents = fixed_pmt;
            bm.snapshot_date = "2026-05-01".into();
            bm.changes = vec![rate_ch("C", "2026-02-01", 6.0, None, RateChangePaymentRule::Recalculate)];
            bm.balance_modifications = vec![ServicingBalanceMod {
                id: "M".into(),
                effective_date: "2026-03-16".into(),
                amount_cents: 100_000,
                reason: "Draw".into(),
                ..Default::default()
            }];
            bm.deposits = vec![
                dep("1", "2026-02-01", 88_849),
                dep("2", "2026-03-01", 86_274),
                dep("3", "2026-04-01", if fixed_pmt.is_none() { 96_551 } else { 86_274 }),
            ];
            let r = evaluate_servicing_loan(&bm).unwrap();
            assert!(
                r.bills[3].opening_balance_cents > 830_000,
                "{:?} fixed={:?} bill4 open too low: {}",
                model,
                fixed_pmt,
                r.bills[3].opening_balance_cents
            );
            assert_eq!(r.bills[2].balance_mod_cents, 100_000, "{:?} fixed={:?}", model, fixed_pmt);
            assert_certified(&format!("balMod {:?} fixed={:?}", model, fixed_pmt), &bm);
            assert_open_bills_close_at_zero(&format!("balMod {:?} fixed={:?}", model, fixed_pmt), &bm);
            if fixed_pmt.is_none() {
                if model == BillingModel::MonthlyOnBalance {
                    assert!(
                        (r.bills.last().unwrap().total_due_cents - 96_551).abs() <= 5,
                        "{:?} recalc after balMod uneven: b5={} last={}",
                        model,
                        r.bills[4].total_due_cents,
                        r.bills.last().unwrap().total_due_cents
                    );
                } else {
                    assert_eq!(
                        r.bills.last().unwrap().total_due_cents,
                        96_292,
                        "{:?} recalc after balMod expected exact $962.92, got {}",
                        model,
                        r.bills.last().unwrap().total_due_cents
                    );
                }
            }
        }
    }

    // 3. Mid-period handoff on 05-05 + TERM +12 on 05-10 across all 3 models matches single-piece loan
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        let deps4 = vec![
            dep("1", "2026-02-01", 88_849),
            dep("2", "2026-03-01", 88_849),
            dep("3", "2026-04-01", 88_849),
            dep("4", "2026-05-01", 88_849),
        ];
        let mut p1 = base_10k(model);
        p1.snapshot_date = "2026-05-05".into();
        p1.deposits = deps4.clone();
        let snap = evaluate_servicing_loan(&p1).unwrap().closing_snapshot;

        let mut ho = base_10k(model);
        ho.start_date = "2026-05-05".into();
        ho.snapshot_date = "2026-05-15".into();
        ho.opening = Some(snap);
        ho.changes = vec![term_ch("T", "2026-05-10", 12, TermChangePaymentRule::Recalculate)];
        let r_ho = evaluate_servicing_loan(&ho).unwrap();

        let mut full = base_10k(model);
        full.snapshot_date = "2026-05-15".into();
        full.deposits = deps4;
        full.changes = vec![term_ch("T", "2026-05-10", 12, TermChangePaymentRule::Recalculate)];
        let r_full = evaluate_servicing_loan(&full).unwrap();

        let jun_ho = r_ho.bills.iter().find(|b| b.due_date == "2026-06-01").unwrap();
        let jun_full = r_full.bills.iter().find(|b| b.due_date == "2026-06-01").unwrap();
        assert_eq!(jun_ho.scheduled_interest_cents, jun_full.scheduled_interest_cents, "{:?}", model);
        assert_eq!(jun_ho.scheduled_interest_cents, 6_798, "{:?}", model);
        assert_eq!(
            r_ho.bills.last().unwrap().total_due_cents,
            r_full.bills.last().unwrap().total_due_cents,
            "{:?}",
            model
        );
        assert_certified(&format!("handoff {:?} ho", model), &ho);
        assert_open_bills_close_at_zero(&format!("handoff {:?} ho", model), &ho);
    }
}

#[test]
fn issue_105_randomized_3_models_5_changes_4_histories_plus_actual_365() {
    let mut rng = Rng::from_env(105);
    let per_cell = 2 * prop_scale();
    let models = [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ];
    let convs = [DayCountConvention::Thirty360, DayCountConvention::Actual365];

    for conv in convs {
        for model in models {
            for change_kind in 0..5usize {
                for hist in 0..4usize {
                    for k in 0..per_cell {
                        let term = rng.range_u32(24, 36);
                        let principal = rng.range_i64(500_000, 2_000_000);
                        let rate_pct = rng.range_i64(8, 18) as f64;
                        let new_rate_pct = rng.range_i64(4, 15) as f64;
                        let mut loan = ServicingLoanInput {
                            id: format!("I105-{:?}-{:?}-{}-{}-{}", conv, model, change_kind, hist, k),
                            name: "I105".into(),
                            start_date: "2026-01-01".into(),
                            snapshot_date: "2026-06-15".into(),
                            principal_cents: principal,
                            annual_rate_bps: (rate_pct * 100.0).round() as i64,
                            annual_rate_pct: Some(rate_pct),
                            term_months: term,
                            billing_model: model,
                            allocation_strategy: AllocationStrategy::Fifo,
                            convention: conv,
                            rounding_mode: RoundingMode::RoundHalfUp,
                            ..Default::default()
                        };
                        let init_rep = evaluate_servicing_loan(&loan).unwrap();
                        let pmt = init_rep.summary.regular_payment_cents;
                        loan.contract_payment_cents = Some(pmt);

                        let ev_d = match change_kind {
                            0 => "2026-05-01",
                            1 => "2026-05-12",
                            2 => "2026-05-01",
                            3 => "2026-05-16",
                            _ => "2026-05-01",
                        };
                        let mut deps = vec![
                            dep("d1", "2026-02-01", pmt),
                            dep("d2", "2026-03-01", pmt),
                            dep("d3", "2026-04-01", pmt),
                        ];
                        match hist {
                            0 => deps.push(dep("d4", "2026-05-01", pmt)), // on time
                            1 => {
                                deps.push(dep("d4", "2026-05-01", pmt));
                                let early_d = if ev_d == "2026-05-01" {
                                    "2026-04-20"
                                } else {
                                    "2026-05-05"
                                };
                                deps.push(dep("d5e", early_d, pmt)); // one bill paid early before ev_d
                            }
                            2 => {
                                deps.push(dep_prin("ex", "2026-03-15", pmt * 2));
                                deps.push(dep("d4", "2026-05-01", pmt));
                            }
                            _ => {} // last bill (05-01) missed
                        }
                        loan.deposits = deps;
                        loan.changes = match change_kind {
                            0 | 1 => vec![term_ch("C", ev_d, 6, TermChangePaymentRule::Recalculate)],
                            2 | 3 => vec![rate_ch("C", ev_d, new_rate_pct, None, RateChangePaymentRule::Recalculate)],
                            _ => vec![rate_ch(
                                "C",
                                ev_d,
                                new_rate_pct,
                                Some("2026-08-01"),
                                RateChangePaymentRule::Recalculate,
                            )],
                        };
                        loan.snapshot_date = "2026-05-20".into();

                        let rep = evaluate_servicing_loan(&loan).unwrap();
                        let tag = loan.id.clone();
                        assert_certified(&tag, &loan);
                        assert_open_bills_close_at_zero(&tag, &loan);

                        // For steady-rate changes (0..=3), post-change unpaid bills must end evenly (within rounding).
                        // In DSI with a missed 05-01 bill viewed on 05-20 (`hist == 3`), #108 intentionally adds the
                        // 19-day late interest accrued after `ev_d` onto the final bill so open bills close at $0.00.
                        if change_kind != 4
                            && model != BillingModel::MonthlyOnBalance
                            && !(hist == 3 && model == BillingModel::DailySimpleInterest)
                        {
                            let post: Vec<i64> = rep
                                .bills
                                .iter()
                                .filter(|b| b.due_date.as_str() > ev_d && b.total_paid_cents == 0 && b.total_due_cents > 0)
                                .map(|b| b.total_due_cents)
                                .collect();
                            if post.len() >= 3 {
                                let mid = post[post.len() / 2];
                                let last = *post.last().unwrap();
                                assert!(
                                    (last - mid).abs() <= (post.len() as i64) + 2,
                                    "{}: uneven last bill {} vs regular {} (post_len={})",
                                    tag,
                                    last,
                                    mid,
                                    post.len()
                                );
                            }
                        }
                    }
                }
            }
        }
    }

    // Skipped-payment preservation under RECALCULATE (AT_END & NEXT_BILL)
    for rule in [SkipInterestRule::AtEnd, SkipInterestRule::NextBill, SkipInterestRule::NextPayments, SkipInterestRule::Waived] {
        let mut l = base_10k(BillingModel::DailySimpleInterest);
        l.snapshot_date = "2026-04-20".into();
        l.deposits = vec![dep("1", "2026-02-01", 88_849), dep("2", "2026-03-01", 88_849)];
        l.changes = vec![
            ServicingChange::Skip {
                id: "S".into(),
                effective_date: "2026-03-10".into(),
                entered_date: None,
                due_date: "2026-04-01".into(),
                interest: rule,
                extend_term: true,
            },
            rate_ch("R", "2026-04-16", 6.0, None, RateChangePaymentRule::Recalculate),
        ];
        assert_certified(&format!("I105 skip {:?}", rule), &l);
        assert_open_bills_close_at_zero(&format!("I105 skip {:?}", rule), &l);
    }
}

// ==================== ISSUE #106 ====================

#[test]
fn issue_106_exact_table_both_orders_same_day_tie_and_modify() {
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        let temp = rate_ch("T", "2026-04-01", 6.0, Some("2026-07-01"), RateChangePaymentRule::Keep);
        let perm = rate_ch("P", "2026-05-01", 9.0, None, RateChangePaymentRule::Keep);
        for (order_name, changes) in [("[T, P]", vec![temp.clone(), perm.clone()]), ("[P, T]", vec![perm, temp])] {
            let mut l = base_10k(model);
            l.contract_payment_cents = None;
            l.changes = changes;
            let interest_at = |d: &str| {
                let mut c = l.clone();
                c.snapshot_date = d.into();
                evaluate_servicing_loan(&c).unwrap().summary.accrued_interest_to_snapshot_cents
            };
            if model != BillingModel::Amortized {
                assert_eq!(interest_at("2026-05-01") - interest_at("2026-04-01"), 5_000, "{:?} {} Apr", model, order_name);
                assert_eq!(interest_at("2026-06-01") - interest_at("2026-05-01"), 5_000, "{:?} {} May", model, order_name);
                assert_eq!(interest_at("2026-07-01") - interest_at("2026-06-01"), 5_000, "{:?} {} Jun", model, order_name);
                assert_eq!(interest_at("2026-08-01") - interest_at("2026-07-01"), 7_500, "{:?} {} Jul", model, order_name);
            } else {
                let mut ref_l = l.clone();
                ref_l.changes = vec![
                    rate_ch("T", "2026-04-01", 6.0, Some("2026-07-01"), RateChangePaymentRule::Keep),
                    rate_ch("P", "2026-07-01", 9.0, None, RateChangePaymentRule::Keep),
                ];
                ref_l.snapshot_date = "2026-08-01".into();
                l.snapshot_date = "2026-08-01".into();
                assert_eq!(
                    evaluate_servicing_loan(&l).unwrap().summary.payoff_quote_cents,
                    evaluate_servicing_loan(&ref_l).unwrap().summary.payoff_quote_cents,
                    "AMORTIZED {}",
                    order_name
                );
            }
            l.snapshot_date = "2026-08-01".into();
            assert_certified(&format!("I106 {:?} {}", model, order_name), &l);
        }

        // Same-day tie: temporary 6% (04-01..07-01) beats permanent 9% (04-01) until 07-01
        if model != BillingModel::Amortized {
            let mut tie = base_10k(model);
            tie.changes = vec![
                rate_ch("T", "2026-04-01", 6.0, Some("2026-07-01"), RateChangePaymentRule::Keep),
                rate_ch("P", "2026-04-01", 9.0, None, RateChangePaymentRule::Keep),
            ];
            let i_at = |d: &str| {
                let mut c = tie.clone();
                c.snapshot_date = d.into();
                evaluate_servicing_loan(&c).unwrap().summary.accrued_interest_to_snapshot_cents
            };
            assert_eq!(i_at("2026-07-01") - i_at("2026-04-01"), 15_000, "{:?} same-day tie Apr-Jun", model);
            assert_eq!(i_at("2026-08-01") - i_at("2026-07-01"), 7_500, "{:?} same-day tie Jul", model);
        }
    }

    // Permanent RATE RECALCULATE during temporary window defers recalculation to `until` (2026-07-01)
    let mut deferred = base_10k(BillingModel::DailySimpleInterest);
    deferred.snapshot_date = "2026-08-01".into();
    deferred.changes = vec![
        rate_ch("T", "2026-04-01", 6.0, Some("2026-07-01"), RateChangePaymentRule::Keep),
        rate_ch("P", "2026-05-01", 9.0, None, RateChangePaymentRule::Recalculate),
    ];
    let r_def = evaluate_servicing_loan(&deferred).unwrap();
    assert_eq!(r_def.bills[4].annual_rate_bps, 600); // May at 6%
    assert_eq!(r_def.bills[5].annual_rate_bps, 600); // June at 6%
    assert_eq!(r_def.bills[7].annual_rate_bps, 900); // Aug at 9%
    assert_certified("I106 deferred permanent recalc", &deferred);

    // MODIFY on 2026-05-01 still governs over prior temporary rate
    let mut m = base_10k(BillingModel::DailySimpleInterest);
    m.snapshot_date = "2026-06-01".into();
    m.changes = vec![
        rate_ch("T", "2026-04-01", 6.0, Some("2026-07-01"), RateChangePaymentRule::Keep),
        ServicingChange::Modify {
            id: "M".into(),
            effective_date: "2026-05-01".into(),
            entered_date: None,
            first_due_date: "2026-06-01".into(),
            annual_rate_bps: None,
            annual_rate_pct: Some(10.0),
            payments: Some(10),
            payment_cents: None,
            unpaid_interest: twinpencils_core::servicing::ModifyUnpaidInterestRule::Keep,
            set_aside_cents: Some(0),
            past_due_bills: twinpencils_core::servicing::ModifyPastDueBillsRule::Keep,
            reason: String::new(),
            ignore_floor: false,
            ignore_cap: false,
        },
    ];
    let r_m = evaluate_servicing_loan(&m).unwrap();
    assert_eq!(r_m.closing_snapshot.current_annual_rate_pct, Some(10.0));
    assert_eq!(r_m.closing_snapshot.temporary_rate_until, None);
    assert_certified("I106 MODIFY overrides temp", &m);
}

#[test]
fn issue_106_permanent_positions_vs_day_sum_and_every_day_handoff() {
    let te = Ymd::new(2026, 4, 1).unwrap();
    let tu = Ymd::new(2026, 7, 1).unwrap();
    let end = Ymd::new(2026, 8, 1).unwrap();

    // Before, first day, inside, last day, after
    for perm_s in ["2026-03-15", "2026-04-01", "2026-05-15", "2026-06-30", "2026-07-15"] {
        let perm_d = Ymd::parse(perm_s).unwrap();
        let mut l = base_10k(BillingModel::DailySimpleInterest);
        l.convention = DayCountConvention::Actual365;
        l.snapshot_date = end.to_iso();
        l.changes = vec![
            rate_ch("T", &te.to_iso(), 6.0, Some(&tu.to_iso()), RateChangePaymentRule::Keep),
            rate_ch("P", perm_s, 9.0, None, RateChangePaymentRule::Keep),
        ];
        let got = evaluate_servicing_loan(&l).unwrap().summary.accrued_interest_to_snapshot_cents;

        let start = Ymd::new(2026, 1, 1).unwrap();
        let mut unrounded_num = 0i128;
        let mut seg_sum = 0i64;
        let mut cur_rate: Option<i128> = None;
        let mut seg_days = 0i128;
        let mut cur = start;
        while cur < end {
            let r_bps = if (te..tu).contains(&cur) {
                600i128
            } else if cur >= perm_d {
                900i128
            } else {
                1200i128
            };
            unrounded_num += 1_000_000i128 * r_bps;
            if cur_rate == Some(r_bps) {
                seg_days += 1;
            } else {
                if let Some(prev_r) = cur_rate {
                    seg_sum += round_rational(
                        1_000_000i128 * prev_r * seg_days,
                        365 * 10_000,
                        RoundingMode::RoundHalfUp,
                    ) as i64;
                }
                cur_rate = Some(r_bps);
                seg_days = 1;
            }
            cur = cur.add_days(1);
        }
        if let Some(prev_r) = cur_rate {
            seg_sum += round_rational(
                1_000_000i128 * prev_r * seg_days,
                365 * 10_000,
                RoundingMode::RoundHalfUp,
            ) as i64;
        }
        let unrounded_day_sum =
            round_rational(unrounded_num, 365 * 10_000, RoundingMode::RoundHalfUp) as i64;
        assert_eq!(got, seg_sum, "perm={} segment sum", perm_s);
        assert!(
            (got - unrounded_day_sum).abs() <= 2,
            "perm={} got={} vs unrounded={}",
            perm_s,
            got,
            unrounded_day_sum
        );
        assert_certified(&format!("I106 perm={}", perm_s), &l);
    }

    // Handoff on EVERY SINGLE DAY of the temporary period [2026-04-01, 2026-07-01)
    let mut full = base_10k(BillingModel::DailySimpleInterest);
    full.snapshot_date = end.to_iso();
    full.changes = vec![
        rate_ch("T", "2026-04-01", 6.0, Some("2026-07-01"), RateChangePaymentRule::Keep),
        rate_ch("P", "2026-05-01", 9.0, None, RateChangePaymentRule::Keep),
    ];
    let expected_end_int = evaluate_servicing_loan(&full).unwrap().summary.accrued_interest_to_snapshot_cents;

    let mut d = te;
    while d < tu {
        let mut p1 = full.clone();
        p1.snapshot_date = d.to_iso();
        let cs = evaluate_servicing_loan(&p1).unwrap().closing_snapshot;
        assert_eq!(cs.current_annual_rate_pct, Some(6.0), "day {}", d);
        assert_eq!(cs.temporary_rate_until.as_deref(), Some("2026-07-01"), "day {}", d);
        if d >= Ymd::new(2026, 5, 1).unwrap() {
            assert_eq!(cs.permanent_annual_rate_pct, Some(9.0), "day {}", d);
        }
        let future_changes: Vec<ServicingChange> = full
            .changes
            .iter()
            .filter(|c| match c {
                ServicingChange::Rate { effective_date, .. } => {
                    Ymd::parse(effective_date).unwrap() > d
                }
                _ => false,
            })
            .cloned()
            .collect();
        let mut p2 = ServicingLoanInput {
            start_date: d.to_iso(),
            snapshot_date: end.to_iso(),
            opening: Some(cs),
            changes: future_changes,
            ..full.clone()
        };
        let r2 = evaluate_servicing_loan(&p2).unwrap();
        assert_eq!(
            r2.summary.accrued_interest_to_snapshot_cents, expected_end_int,
            "handoff on {} diverged",
            d
        );
        p2.id = format!("HO-{}", d);
        assert_certified(&format!("I106 handoff {}", d), &p2);
        d = d.add_days(1);
    }
}

// ==================== ISSUE #107 ====================

#[test]
fn issue_107_mob_mid_period_rate_change_whole_and_by_days() {
    for (pm, exp_i, exp_p, exp_rem) in [
        (PartialMonthRule::Whole, 8_415, 80_434, 761_080),
        (PartialMonthRule::ByDays, 6_312, 82_537, 758_977),
    ] {
        let mut l = base_10k(BillingModel::MonthlyOnBalance);
        l.partial_months = pm;
        l.snapshot_date = "2026-04-01".into();
        l.changes = vec![rate_ch("R", "2026-03-16", 6.0, None, RateChangePaymentRule::Keep)];
        l.deposits = vec![dep("1", "2026-02-01", 88_849), dep("2", "2026-03-01", 88_849)];
        let before = evaluate_servicing_loan(&l).unwrap();
        assert_eq!(before.bills[2].scheduled_interest_cents, exp_i, "{:?} bill int", pm);
        assert_eq!(before.bills[2].scheduled_principal_cents, exp_p, "{:?} bill prin", pm);
        assert_eq!(before.summary.accrued_interest_to_snapshot_cents, exp_i, "{:?} quote int", pm);

        l.deposits.push(dep("3", "2026-04-01", 88_849));
        let after = evaluate_servicing_loan(&l).unwrap();
        let tr = after.deposit_traces.last().unwrap();
        assert_eq!(tr.allocated_interest_cents, exp_i, "{:?} trace int", pm);
        assert_eq!(tr.allocated_principal_cents, exp_p, "{:?} trace prin", pm);
        assert_eq!(after.bills[2].paid_interest_cents, exp_i, "{:?} paid int", pm);
        assert_eq!(after.bills[2].paid_principal_cents, exp_p, "{:?} paid prin", pm);
        assert_eq!(after.summary.remaining_principal_cents, exp_rem, "{:?} rem prin", pm);
        assert_eq!(after.bills[3].opening_balance_cents, exp_rem, "{:?} May open", pm);
        assert_certified(&format!("I107 rate {:?}", pm), &l);
        assert_open_bills_close_at_zero(&format!("I107 rate {:?}", pm), &l);
    }

    // 36-month $12,000 @ 18% cut to 9% on 2026-07-20 closes cleanly without a phantom trailing bill
    let mut l36 = ServicingLoanInput {
        id: "M36".into(),
        name: "M36".into(),
        start_date: "2026-01-15".into(),
        snapshot_date: "2026-08-15".into(),
        principal_cents: 1_200_000,
        annual_rate_bps: 1800,
        annual_rate_pct: Some(18.0),
        term_months: 36,
        billing_model: BillingModel::MonthlyOnBalance,
        partial_months: PartialMonthRule::Whole,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfUp,
        changes: vec![rate_ch("R", "2026-07-20", 9.0, None, RateChangePaymentRule::Keep)],
        ..Default::default()
    };
    let pmt = evaluate_servicing_loan(&l36).unwrap().summary.regular_payment_cents;
    l36.contract_payment_cents = Some(pmt);
    for m in 1..=7 {
        let d = Ymd::new(2026, 1, 15).unwrap().add_months(m, Some(15)).to_iso();
        l36.deposits.push(dep(&format!("p{}", m), &d, pmt));
    }
    assert_certified("I107 36m", &l36);
    assert_open_bills_close_at_zero("I107 36m", &l36);
}

#[test]
fn issue_107_mob_suspensions_all_three_cases_plus_combined_rate_and_suspend() {
    let stop = |d: &str| ServicingChange::AccrualSuspend {
        id: "S".into(),
        effective_date: d.into(),
        entered_date: None,
        reason: String::new(),
    };
    let start = |d: &str| ServicingChange::AccrualResume {
        id: "G".into(),
        effective_date: d.into(),
        entered_date: None,
        reason: String::new(),
    };
    let cases = [
        ("stopped 03-06", vec![stop("2026-03-06")], 1_403, 1_403, 1_403, 754_068),
        ("stopped 03-06 started 03-16", vec![stop("2026-03-06"), start("2026-03-16")], 5_611, 1_403, 2_806, 758_276),
        ("stopped 03-01 started 03-06", vec![stop("2026-03-01"), start("2026-03-06")], 7_013, 2_805, 4_208, 759_678),
    ];
    for (name, changes, exp_bill, exp_0316, exp_0321, exp_may_open) in cases {
        for pm in [PartialMonthRule::Whole, PartialMonthRule::ByDays] {
            let at = |snap: &str, pay_apr: bool| {
                let mut l = base_10k(BillingModel::MonthlyOnBalance);
                l.partial_months = pm;
                l.snapshot_date = snap.into();
                l.changes = changes.clone();
                l.deposits = vec![dep("1", "2026-02-01", 88_849), dep("2", "2026-03-01", 88_849)];
                if pay_apr {
                    l.deposits.push(dep("3", "2026-04-01", 88_849));
                }
                l
            };
            let b_apr = evaluate_servicing_loan(&at("2026-04-01", false)).unwrap();
            assert_eq!(b_apr.bills[2].scheduled_interest_cents, exp_bill, "{} {:?}", name, pm);
            assert_eq!(b_apr.summary.accrued_interest_to_snapshot_cents, exp_bill, "{} {:?} quote", name, pm);
            assert_eq!(evaluate_servicing_loan(&at("2026-03-16", false)).unwrap().summary.accrued_interest_to_snapshot_cents, exp_0316, "{} {:?} 03-16", name, pm);
            assert_eq!(evaluate_servicing_loan(&at("2026-03-21", false)).unwrap().summary.accrued_interest_to_snapshot_cents, exp_0321, "{} {:?} 03-21", name, pm);
            let paid_l = at("2026-04-01", true);
            let paid = evaluate_servicing_loan(&paid_l).unwrap();
            assert_eq!(paid.deposit_traces.last().unwrap().allocated_interest_cents, exp_bill, "{} {:?} trace", name, pm);
            assert_eq!(paid.summary.remaining_principal_cents, exp_may_open, "{} {:?} rem", name, pm);
            assert_eq!(paid.bills[3].opening_balance_cents, exp_may_open, "{} {:?} may open", name, pm);
            assert_certified(&format!("I107 {} {:?}", name, pm), &paid_l);
            assert_open_bills_close_at_zero(&format!("I107 {} {:?}", name, pm), &paid_l);
        }
    }

    // Combined contract rate drop (03-16) AND suspension (03-21) under WHOLE:
    // 03-01..03-21 at 12% (20d -> $56.10), 03-21..04-01 at 0% (suspended!)
    let mut combo = base_10k(BillingModel::MonthlyOnBalance);
    combo.partial_months = PartialMonthRule::Whole;
    combo.snapshot_date = "2026-04-01".into();
    combo.changes = vec![
        rate_ch("R", "2026-03-16", 6.0, None, RateChangePaymentRule::Keep),
        stop("2026-03-21"),
    ];
    combo.deposits = vec![dep("1", "2026-02-01", 88_849), dep("2", "2026-03-01", 88_849)];
    let rc_before = evaluate_servicing_loan(&combo).unwrap();
    assert_eq!(rc_before.bills[2].scheduled_interest_cents, rc_before.summary.accrued_interest_to_snapshot_cents);
    assert_eq!(rc_before.bills[2].scheduled_interest_cents, 5_610);
    combo.deposits.push(dep("3", "2026-04-01", 88_849));
    let rc_after = evaluate_servicing_loan(&combo).unwrap();
    assert_eq!(rc_after.deposit_traces.last().unwrap().allocated_interest_cents, 5_610);
    assert_eq!(rc_after.bills[2].paid_interest_cents, 5_610);
    assert_certified("I107 combined rate+suspend WHOLE", &combo);
}

#[test]
fn issue_107_randomized_mob_whole_and_by_days_consistency_sweep() {
    let mut rng = Rng::from_env(107);
    let cases = 15 * prop_scale();
    for pm in [PartialMonthRule::Whole, PartialMonthRule::ByDays] {
        for i in 0..cases {
            let principal = rng.range_i64(200_000, 2_000_000);
            let rate_pct = rng.range_i64(6, 20) as f64;
            let new_rate_pct = rng.range_i64(2, 18) as f64;
            let ev_day = rng.range_u32(2, 27);
            let mut l = ServicingLoanInput {
                id: format!("I107R-{:?}-{}", pm, i),
                name: "I107R".into(),
                start_date: "2026-01-01".into(),
                snapshot_date: "2026-04-01".into(),
                principal_cents: principal,
                annual_rate_bps: (rate_pct * 100.0).round() as i64,
                annual_rate_pct: Some(rate_pct),
                term_months: 12,
                billing_model: BillingModel::MonthlyOnBalance,
                partial_months: pm,
                allocation_strategy: AllocationStrategy::Fifo,
                convention: DayCountConvention::Thirty360,
                rounding_mode: RoundingMode::RoundHalfUp,
                ..Default::default()
            };
            let pmt = evaluate_servicing_loan(&l).unwrap().summary.regular_payment_cents;
            l.contract_payment_cents = Some(pmt);
            l.deposits = vec![dep("1", "2026-02-01", pmt), dep("2", "2026-03-01", pmt)];

            let ev_date = format!("2026-03-{:02}", ev_day);
            match i % 3 {
                0 => l.changes = vec![rate_ch("R", &ev_date, new_rate_pct, None, RateChangePaymentRule::Keep)],
                1 => {
                    l.changes = vec![ServicingChange::AccrualSuspend {
                        id: "S".into(),
                        effective_date: ev_date.clone(),
                        entered_date: None,
                        reason: String::new(),
                    }];
                    // While suspended, accrued interest MUST stay flat from day t to t+1
                    let mut d1 = l.clone();
                    d1.snapshot_date = format!("2026-03-{:02}", ev_day.min(27));
                    let mut d2 = l.clone();
                    d2.snapshot_date = format!("2026-03-{:02}", (ev_day + 1).min(28));
                    assert_eq!(
                        evaluate_servicing_loan(&d1).unwrap().summary.accrued_interest_to_snapshot_cents,
                        evaluate_servicing_loan(&d2).unwrap().summary.accrued_interest_to_snapshot_cents,
                        "{}: accrual grew while suspended",
                        l.id
                    );
                }
                _ => {
                    let resume_d = format!("2026-03-{:02}", (ev_day + 2).min(29));
                    l.changes = vec![
                        ServicingChange::AccrualSuspend {
                            id: "S".into(),
                            effective_date: ev_date,
                            entered_date: None,
                            reason: String::new(),
                        },
                        ServicingChange::AccrualResume {
                            id: "G".into(),
                            effective_date: resume_d,
                            entered_date: None,
                            reason: String::new(),
                        },
                    ];
                }
            }
            let before = evaluate_servicing_loan(&l).unwrap();
            assert_eq!(
                before.bills[2].scheduled_interest_cents,
                before.summary.accrued_interest_to_snapshot_cents,
                "{}: bill != quote",
                l.id
            );
            l.deposits.push(dep("3", "2026-04-01", pmt));
            let after = evaluate_servicing_loan(&l).unwrap();
            let tr = after.deposit_traces.last().unwrap();
            assert_eq!(after.bills[2].paid_interest_cents, tr.allocated_interest_cents, "{}: paid int != trace", l.id);
            assert_eq!(after.bills[2].paid_principal_cents, tr.allocated_principal_cents, "{}: paid prin != trace", l.id);
            assert_eq!(after.bills[3].opening_balance_cents, after.summary.remaining_principal_cents, "{}: next open != rem", l.id);
            assert_certified(&l.id, &l);
        }
    }
}

// ==================== ISSUE #108 ====================

#[test]
fn issue_108_exact_four_histories_all_three_models() {
    let paid = |months: &[usize], day: &str| -> Vec<ServicingDeposit> {
        months
            .iter()
            .map(|&m| dep(&format!("p{}", m), &format!("2026-{:02}-{}", m, day), 88_849))
            .collect()
    };
    let mut h1 = paid(&[2, 3, 4, 5, 6, 7], "01");
    h1.push(dep_prin("ex", "2026-03-01", 50_000));
    let mut h2 = paid(&[2, 3, 4, 5, 7], "01");
    h2.push(dep_prin("ex", "2026-03-01", 300_000));
    let h3 = paid(&[2, 3, 4, 5, 6, 7], "06");
    let h4 = paid(&[1, 2, 3, 4, 5, 6], "26");

    let expectations: Vec<(&str, Vec<ServicingDeposit>, BillingModel, &str, i64)> = vec![
        ("1. $500 extra", h1.clone(), BillingModel::DailySimpleInterest, "2027-01-01", 33_616),
        ("1. $500 extra", h1.clone(), BillingModel::MonthlyOnBalance, "2027-01-01", 33_616),
        ("1. $500 extra", h1, BillingModel::Amortized, "2027-01-01", 38_847),
        ("2. $3k extra + missed Jun", h2.clone(), BillingModel::DailySimpleInterest, "2026-10-01", 29_817),
        ("2. $3k extra + missed Jun", h2.clone(), BillingModel::MonthlyOnBalance, "2026-10-01", 29_387),
        ("2. $3k extra + missed Jun", h2, BillingModel::Amortized, "2026-10-01", 50_150),
        ("3. 5d late", h3, BillingModel::DailySimpleInterest, "2027-01-01", 89_801),
        ("4. 5d early", h4, BillingModel::DailySimpleInterest, "2027-01-01", 87_886),
    ];

    for (name, deposits, model, exp_due, exp_cents) in expectations {
        let mut l = base_10k(model);
        l.snapshot_date = "2026-07-15".into();
        l.deposits = deposits;
        let rep = evaluate_servicing_loan(&l).unwrap();
        let last_open = rep
            .bills
            .iter()
            .rfind(|b| b.remaining_due_cents > 0)
            .unwrap();
        assert_eq!(last_open.due_date, exp_due, "{} {:?}", name, model);
        assert_eq!(last_open.remaining_due_cents, exp_cents, "{} {:?}", name, model);
        assert_open_bills_close_at_zero(&format!("{} {:?}", name, model), &l);
        assert_certified(&format!("{} {:?}", name, model), &l);
    }

    // Also on maturity day 2027-01-01 for Cases 1 and 4 (prior 11 bills paid)
    let mut c1_mat = base_10k(BillingModel::DailySimpleInterest);
    c1_mat.snapshot_date = "2027-01-01".into();
    c1_mat.deposits = paid(&[2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12], "01");
    c1_mat.deposits.push(dep_prin("ex", "2026-03-01", 50_000));
    let r1 = evaluate_servicing_loan(&c1_mat).unwrap();
    assert_eq!(r1.bills.last().unwrap().remaining_due_cents, 33_616);
    assert_eq!(r1.bills.last().unwrap().remaining_due_cents, r1.summary.payoff_quote_cents);
    assert_certified("I108 c1 maturity", &c1_mat);
    assert_open_bills_close_at_zero("I108 c1 maturity", &c1_mat);

    let mut c4_mat = base_10k(BillingModel::DailySimpleInterest);
    c4_mat.snapshot_date = "2027-01-01".into();
    // Case 4: first 6 bills (due Feb..Jul) paid 5 days early (26th of Jan..Jun), remaining 5 (due Aug..Dec) paid on time
    c4_mat.deposits = paid(&[1, 2, 3, 4, 5, 6], "26");
    c4_mat.deposits.extend(paid(&[8, 9, 10, 11, 12], "01"));
    let r4 = evaluate_servicing_loan(&c4_mat).unwrap();
    assert_eq!(r4.bills.last().unwrap().remaining_due_cents, 87_886);
    assert_eq!(r4.bills.last().unwrap().remaining_due_cents, r4.summary.payoff_quote_cents);
    assert_certified("I108 c4 maturity", &c4_mat);
    assert_open_bills_close_at_zero("I108 c4 maturity", &c4_mat);

    // Partial unpaid maturity check (only months 2..=7 paid on 2027-01-01)
    let mut c1_partial = base_10k(BillingModel::DailySimpleInterest);
    c1_partial.snapshot_date = "2027-01-01".into();
    c1_partial.deposits = paid(&[2, 3, 4, 5, 6, 7], "01");
    c1_partial.deposits.push(dep_prin("ex", "2026-03-01", 50_000));
    let rp = evaluate_servicing_loan(&c1_partial).unwrap();
    let open_sum: i64 = rp.bills.iter().map(|b| b.remaining_due_cents).sum();
    assert_eq!(open_sum, rp.summary.payoff_quote_cents);
    assert_certified("I108 c1 partial maturity", &c1_partial);
    assert_open_bills_close_at_zero("I108 c1 partial maturity", &c1_partial);
}

#[test]
fn issue_108_randomized_9_histories_all_3_models_and_certificate_tamper_killers() {
    let mut rng = Rng::from_env(108);
    let per_cell = 3 * prop_scale();
    let models = [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ];
    for model in models {
        for hist in 0..9usize {
            for i in 0..per_cell {
                let term = rng.range_u32(12, 30);
                let principal = rng.range_i64(400_000, 2_000_000);
                let rate_pct = rng.range_i64(6, 18) as f64;
                let mut l = ServicingLoanInput {
                    id: format!("I108R-{:?}-{}-{}", model, hist, i),
                    name: "I108R".into(),
                    start_date: "2026-01-01".into(),
                    snapshot_date: "2026-06-15".into(),
                    principal_cents: principal,
                    annual_rate_bps: (rate_pct * 100.0).round() as i64,
                    annual_rate_pct: Some(rate_pct),
                    term_months: term,
                    billing_model: model,
                    allocation_strategy: AllocationStrategy::Fifo,
                    convention: DayCountConvention::Thirty360,
                    rounding_mode: RoundingMode::RoundHalfUp,
                    ..Default::default()
                };
                let pmt = evaluate_servicing_loan(&l).unwrap().summary.regular_payment_cents;
                l.contract_payment_cents = Some(pmt);
                let paid_n = 5usize;
                let mut deps = Vec::new();
                for m in 1..=paid_n {
                    let due = Ymd::new(2026, 1, 1).unwrap().add_months(m as i32, Some(1));
                    let skip_m = matches!(hist, 3..=5) && m == 4;
                    if skip_m {
                        continue;
                    }
                    let pay_d = match hist {
                        6 => due.add_days(rng.range_i64(1, 9)),
                        7 => due.add_days(-rng.range_i64(1, 9)),
                        _ => due,
                    };
                    let amt = if hist == 8 && m == paid_n { pmt / 2 } else { pmt };
                    deps.push(dep(&format!("p{}", m), &pay_d.to_iso(), amt));
                }
                match hist {
                    1 | 3 => deps.push(dep_prin("ex", "2026-03-01", rng.range_i64(100, pmt - 1))),
                    2 | 4 => deps.push(dep_prin("ex", "2026-03-01", rng.range_i64(pmt, pmt * 3))),
                    _ => {}
                }
                l.deposits = deps;
                assert_open_bills_close_at_zero(&l.id, &l);
                assert_certified(&l.id, &l);
            }
        }
    }

    // Skipped-payment loans with all 4 rules close at exact $0.00
    for rule in [SkipInterestRule::Waived, SkipInterestRule::AtEnd, SkipInterestRule::NextBill, SkipInterestRule::NextPayments] {
        for model in models {
            let mut s = base_10k(model);
            s.snapshot_date = "2026-04-15".into();
            s.deposits = vec![dep("1", "2026-02-01", 88_849)];
            s.changes = vec![ServicingChange::Skip {
                id: "S".into(),
                effective_date: "2026-02-10".into(),
                entered_date: None,
                due_date: "2026-03-01".into(),
                interest: rule,
                extend_term: true,
            }];
            assert_open_bills_close_at_zero(&format!("I108 skip {:?} {:?}", model, rule), &s);
            assert_certified(&format!("I108 skip {:?} {:?}", model, rule), &s);
        }
    }

    // Tamper killer 1: tampering a bill's remainingDueCents by 1¢ MUST fail INV_SCHEDULE_CONSERVATION
    let l_tamper = base_10k(BillingModel::DailySimpleInterest);
    let mut bad_rep = evaluate_servicing_loan(&l_tamper).unwrap();
    let last_idx = bad_rep.bills.len() - 1;
    bad_rep.bills[last_idx].remaining_due_cents += 1;
    let bad_cert = verify_servicing_report_invariants(&l_tamper, &bad_rep).unwrap();
    assert_eq!(bad_cert.status, "INVARIANT_FAILED");

    // Tamper killer 2: tampering MOB paid bill split vs deposit trace MUST fail INV_BILL_CONSERVATION
    let mut mob_t = base_10k(BillingModel::MonthlyOnBalance);
    mob_t.snapshot_date = "2026-02-01".into();
    mob_t.deposits = vec![dep("1", "2026-02-01", 88_849)];
    let mut mob_bad = evaluate_servicing_loan(&mob_t).unwrap();
    mob_bad.bills[0].paid_interest_cents += 1;
    mob_bad.bills[0].paid_principal_cents -= 1;
    let mob_cert = verify_servicing_report_invariants(&mob_t, &mob_bad).unwrap();
    assert_eq!(mob_cert.status, "INVARIANT_FAILED");
    assert!(
        !mob_cert
            .invariants
            .iter()
            .find(|i| i.id == "INV_BILL_CONSERVATION")
            .unwrap()
            .passed
    );
}

#[test]
fn issue_108_amortized_edge_regressions_f3_540_f8_dated_fee_and_f3_1184_maturity_shortfall() {
    use twinpencils_core::servicing::{
        DatedFeeKind, PaymentFrequency, ServicingDatedFee, ServicingFeeItem,
    };

    // F3-540: AMORTIZED + IO=2 + per_term_fees=2166 + balMod=+83441 + convert_excess_to_principal=true
    let f3_540 = ServicingLoanInput {
        id: "F3-540".into(),
        name: "F3-540".into(),
        start_date: "2023-03-07".into(),
        snapshot_date: "2023-06-14".into(),
        principal_cents: 747_285,
        annual_rate_bps: 1916,
        term_months: 41,
        billing_model: BillingModel::Amortized,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::ActualActual,
        rounding_mode: RoundingMode::RoundHalfOdd,
        convert_excess_to_principal: true,
        interest_only_periods: 2,
        per_term_fees: vec![ServicingFeeItem {
            period: 1,
            fee_cents: 2_166,
            label: "Late Fee".into(),
            ..Default::default()
        }],
        balance_modifications: vec![ServicingBalanceMod {
            id: "BM1".into(),
            effective_date: "2023-03-26".into(),
            amount_cents: 83_441,
            reason: "Adjustment".into(),
            ..Default::default()
        }],
        deposits: vec![
            dep("D0", "2023-04-24", 174_898),
            dep("D1", "2023-09-12", 246_346),
            dep("D2", "2023-04-12", 54_738),
        ],
        ..Default::default()
    };
    assert_certified("F3-540", &f3_540);
    assert_open_bills_close_at_zero("F3-540", &f3_540);

    // F8: AMORTIZED + low contract payment + large dated fee > 3x low payment (fees_count_toward_delinquency=false)
    let mut f8 = ServicingLoanInput {
        id: "F8-DATED-FEE".into(),
        name: "F8-DATED-FEE".into(),
        start_date: "2025-01-15".into(),
        snapshot_date: "2025-04-20".into(),
        principal_cents: 500_000,
        annual_rate_bps: 1800,
        term_months: 24,
        billing_model: BillingModel::Amortized,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::ActualActualIcma,
        rounding_mode: RoundingMode::RoundHalfUp,
        ..Default::default()
    };
    let probe = evaluate_servicing_loan(&f8).unwrap();
    let low_pmt = (probe.summary.regular_payment_cents / 3).max(500);
    f8.contract_payment_cents = Some(low_pmt);
    let sched_probe = evaluate_servicing_loan(&f8).unwrap();
    for b in sched_probe.bills.iter().take(3) {
        f8.deposits.push(dep(&format!("OT-{}", b.bill_no), &b.due_date, b.total_due_cents));
    }
    f8.fees.push(ServicingDatedFee {
        id: "F1".into(),
        effective_date: "2025-02-04".into(),
        amount_cents: low_pmt * 4,
        kind: DatedFeeKind::Late,
        label: "Large Late".into(),
        waived_date: None,
        entered_date: None,
        waive_entered_date: None,
        bill_due_date: None,
    });
    let f8_rep = evaluate_servicing_loan(&f8).unwrap();
    assert_eq!(f8_rep.summary.total_past_due_cents, 0);
    assert_certified("F8-DATED-FEE", &f8);
    assert_open_bills_close_at_zero("F8-DATED-FEE", &f8);

    // F3-1184: AMORTIZED maturity day with BiWeekly, CustomOrder, skip=[2], per_term_fees=4704
    let f3_1184 = ServicingLoanInput {
        id: "F3-1184".into(),
        name: "F3-1184".into(),
        start_date: "2026-05-31".into(),
        snapshot_date: "2026-12-27".into(),
        principal_cents: 1_144_641,
        annual_rate_bps: 1127,
        term_months: 15,
        origination_fee_cents: 12_803,
        billing_model: BillingModel::Amortized,
        allocation_strategy: AllocationStrategy::CustomOrder,
        custom_waterfall: vec!["FEES".into(), "INTEREST".into(), "PRINCIPAL".into()],
        payment_frequency: PaymentFrequency::BiWeekly,
        convention: DayCountConvention::Actual360,
        rounding_mode: RoundingMode::RoundCeil,
        skipped_periods: vec![2],
        per_term_fees: vec![ServicingFeeItem {
            period: 1,
            fee_cents: 4_704,
            label: "Late Fee".into(),
            ..Default::default()
        }],
        deposits: vec![
            dep("D0", "2026-11-20", 161_285),
            dep("D1", "2026-07-30", 249_783),
        ],
        ..Default::default()
    };
    let r1184 = evaluate_servicing_loan(&f3_1184).unwrap();
    // FTC § 444.4: past-due bills (d < snapshot) must not absorb the Bill 1 fee shortfall
    let open_sum_1184: i64 = r1184.bills.iter().map(|b| b.remaining_due_cents).sum();
    assert_eq!(open_sum_1184, r1184.summary.payoff_quote_cents);
    assert_certified("F3-1184", &f3_1184);
    assert_open_bills_close_at_zero("F3-1184", &f3_1184);

    // F3-1416: AMORTIZED future closed bill (d > snapshot) with unpaid interest from CustomOrder FEES->PRINCIPAL->INTEREST
    let f3_1416 = ServicingLoanInput {
        id: "F3-1416".into(),
        name: "F3-1416".into(),
        start_date: "2023-05-02".into(),
        snapshot_date: "2023-05-30".into(),
        principal_cents: 402_536,
        annual_rate_bps: 582,
        term_months: 7,
        billing_model: BillingModel::Amortized,
        allocation_strategy: AllocationStrategy::CustomOrder,
        custom_waterfall: vec!["FEES".into(), "PRINCIPAL".into(), "INTEREST".into()],
        convention: DayCountConvention::Actual360,
        rounding_mode: RoundingMode::RoundCeil,
        convert_excess_to_principal: true,
        interest_only_periods: 2,
        per_term_fees: vec![ServicingFeeItem {
            period: 1,
            fee_cents: 3_652,
            label: "Late Fee".into(),
            ..Default::default()
        }],
        balance_modifications: vec![ServicingBalanceMod {
            id: "BM1".into(),
            effective_date: "2023-06-29".into(),
            amount_cents: -55_411,
            reason: "Adjustment".into(),
            ..Default::default()
        }],
        deposits: vec![
            dep("D0", "2023-05-17", 16_395),
            dep("D1", "2023-10-15", 7_909),
        ],
        ..Default::default()
    };
    assert_certified("F3-1416", &f3_1416);
    assert_open_bills_close_at_zero("F3-1416", &f3_1416);
}
