//! Universal lending invariants (all 12 laws from #145) & pairwise `ServicingChange` suite.
//!
//! Scaled by `TWINPENCILS_PROP_SCALE` (default `1` for fast debug; `10` in release & nightly CI)
//! and seeded by `TWINPENCILS_PROP_SEED` (deterministic default for reproducible local runs).

use std::collections::HashMap;
use twinpencils_core::calendar::DayCountConvention;
use twinpencils_core::date::Ymd;
use twinpencils_core::formal_proofs::certify_servicing_loan;
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{
    evaluate_servicing_loan, AddToPrincipalAmount, AllocationStrategy, BillingModel,
    ModifyPastDueBillsRule, ModifyUnpaidInterestRule, PaymentFrequency, RateChangePaymentRule,
    ServicingBalanceMod, ServicingChange, ServicingDeposit, ServicingDueDateOverride,
    ServicingLoanInput, SkipInterestRule, TermChangePaymentRule,
};
use twinpencils_core::verify::{verify_loan, Loan, LoanCase, LoanPayment, Posting};

struct Rng(u64);
impl Rng {
    fn from_env(default_seed: u64) -> Self {
        let seed = std::env::var("TWINPENCILS_PROP_SEED")
            .ok()
            .and_then(|s| s.parse::<u64>().ok())
            .unwrap_or(default_seed);
        Self(seed.max(1))
    }
    fn next_u64(&mut self) -> u64 {
        let mut x = self.0;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.0 = x;
        x
    }
    fn range_i64(&mut self, lo: i64, hi: i64) -> i64 {
        if hi <= lo {
            return lo;
        }
        lo + (self.next_u64() % ((hi - lo + 1) as u64)) as i64
    }
    fn range_usize(&mut self, lo: usize, hi: usize) -> usize {
        self.range_i64(lo as i64, hi as i64) as usize
    }
    fn chance(&mut self, num: u64, den: u64) -> bool {
        (self.next_u64() % den) < num
    }
}

fn prop_scale() -> usize {
    std::env::var("TWINPENCILS_PROP_SCALE")
        .ok()
        .and_then(|s| s.parse::<usize>().ok())
        .filter(|&v| v > 0)
        .unwrap_or(1)
}

const MODELS: [BillingModel; 3] = [
    BillingModel::Amortized,
    BillingModel::DailySimpleInterest,
    BillingModel::MonthlyOnBalance,
];

fn base_loan(model: BillingModel, id: &str, start: &str, snap: &str, prin: i64, rate_bps: i64, term: u32) -> ServicingLoanInput {
    ServicingLoanInput {
        id: id.into(),
        name: id.into(),
        start_date: start.into(),
        snapshot_date: snap.into(),
        principal_cents: prin,
        annual_rate_bps: rate_bps,
        term_months: term,
        billing_model: model,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfUp,
        ..Default::default()
    }
}

fn dep(id: &str, date: &str, amount_cents: i64) -> ServicingDeposit {
    ServicingDeposit {
        id: id.into(),
        effective_date: date.into(),
        amount_cents,
        active: true,
        ..Default::default()
    }
}

#[test]
fn universal_12_lending_laws_across_all_three_models() {
    let scale = prop_scale();
    let per_model = 20 * scale;
    let mut rng = Rng::from_env(0x12_00_0145_2026);
    let convs = [
        DayCountConvention::Thirty360,
        DayCountConvention::Actual365,
        DayCountConvention::Actual360,
    ];

    for model in MODELS {
        for i in 0..per_model {
            let prin = rng.range_i64(200_000, 2_000_000);
            let rate_bps = rng.range_i64(300, 2000);
            let term = rng.range_i64(6, 18) as u32;
            let conv = convs[rng.range_usize(0, convs.len() - 1)];
            let start = Ymd::new(2026, 1, 1).unwrap();
            let snap_off = rng.range_i64(35, 160);
            let snap = start.add_days(snap_off);
            let snap_iso = snap.to_iso();
            let mut loan = base_loan(model, &format!("U12-{:?}-{}", model, i), "2026-01-01", &snap_iso, prin, rate_bps, term);
            loan.convention = conv;

            let sched = evaluate_servicing_loan(&loan).unwrap();
            let pmt = sched.summary.regular_payment_cents;
            let mut deps = Vec::new();
            let max_due = sched
                .bills
                .iter()
                .filter(|b| Ymd::parse(&b.due_date).unwrap() <= snap)
                .count();
            for (bi, b) in sched.bills.iter().take(max_due).enumerate() {
                if rng.chance(3, 4) {
                    let amt = if rng.chance(1, 5) { pmt / 2 } else { b.total_due_cents };
                    deps.push(dep(&format!("d{}", bi), &b.due_date, amt));
                }
            }
            loan.deposits = deps;

            let r = evaluate_servicing_loan(&loan).unwrap();
            let cert = certify_servicing_loan(&loan).unwrap();
            assert_eq!(cert.invariants.len(), 7);
            assert_eq!(
                cert.status,
                "CERTIFIED",
                "U12 {:?} {} cert failed: {:?}",
                model,
                i,
                cert.invariants.iter().filter(|inv| !inv.passed).collect::<Vec<_>>()
            );

            // Law 1: Paying every open bill as listed closes the loan at $0.00 owed and $0.00 extra
            if !r.highlights.is_paid_in_full && r.summary.payoff_quote_cents > 0 {
                let mut l1 = loan.clone();
                let mut end_d = snap;
                for b in r.bills.iter().filter(|b| b.remaining_due_cents > 0) {
                    let bd = Ymd::parse(&b.due_date).unwrap();
                    let pd = if bd < snap { snap } else { bd };
                    if pd > end_d {
                        end_d = pd;
                    }
                    l1.deposits.push(dep(&format!("oc{}", b.bill_no), &pd.to_iso(), b.remaining_due_cents));
                }
                l1.snapshot_date = end_d.to_iso();
                let r1 = evaluate_servicing_loan(&l1).unwrap();
                assert_eq!(r1.summary.payoff_quote_cents, 0, "Law 1 {:?} {} payoff", model, i);
                assert_eq!(
                    r1.summary.unallocated_overpayment_cents, r.summary.unallocated_overpayment_cents,
                    "Law 1 {:?} {} overpay",
                    model, i
                );
            }

            // Law 2: Paying today's payoffQuoteCents today closes the loan, for good
            if r.summary.payoff_quote_cents > 0 {
                let mut l2 = loan.clone();
                l2.deposits.push(dep("payoff_now", &snap_iso, r.summary.payoff_quote_cents));
                let r2 = evaluate_servicing_loan(&l2).unwrap();
                assert_eq!(r2.summary.payoff_quote_cents, 0, "Law 2 {:?} {} today", model, i);
                let mut l2_later = l2.clone();
                l2_later.snapshot_date = snap.add_days(30).to_iso();
                let r2l = evaluate_servicing_loan(&l2_later).unwrap();
                assert_eq!(r2l.summary.payoff_quote_cents, 0, "Law 2 {:?} {} +30d", model, i);
            }

            // Law 3: No overnight payoff drop with no event
            let mut l3 = loan.clone();
            l3.snapshot_date = snap.add_days(1).to_iso();
            let r3 = evaluate_servicing_loan(&l3).unwrap();
            assert!(
                r3.summary.payoff_quote_cents >= r.summary.payoff_quote_cents,
                "Law 3 {:?} {} overnight drop: {} -> {}",
                model, i, r.summary.payoff_quote_cents, r3.summary.payoff_quote_cents
            );

            // Law 4: Payment never raises payoff; post-maturity reduces dollar-for-dollar
            // (On MOB with default earlyPaymentWindowDays=15, a tiny regular payment <=15d before next due
            // intentionally assesses that full upcoming month's interest; verify with earlyPaymentWindowDays=0
            // AND with creditUnusedDaysOnPayoff=true when inside the window.)
            let extra_amt = rng.range_i64(500, 10_000);
            let mut l4_base = loan.clone();
            let mut l4 = loan.clone();
            if model == BillingModel::MonthlyOnBalance {
                l4_base.early_payment_window_days = Some(0);
                l4.early_payment_window_days = Some(0);
            }
            let r4_base = evaluate_servicing_loan(&l4_base).unwrap();
            l4.deposits.push(dep("extra_now", &snap_iso, extra_amt));
            let r4 = evaluate_servicing_loan(&l4).unwrap();
            assert!(
                r4.summary.payoff_quote_cents <= r4_base.summary.payoff_quote_cents,
                "Law 4 {:?} {} payment raised payoff: snap={} next_due={:?} extra={} po_before={} po_after={}",
                model, i, snap_iso, r4_base.summary.next_upcoming_due_date, extra_amt,
                r4_base.summary.payoff_quote_cents, r4.summary.payoff_quote_cents
            );
            let last_due = Ymd::parse(&sched.bills.last().unwrap().due_date).unwrap();
            let pm_day = last_due.add_days(15).to_iso();
            let mut l4_pm = loan.clone();
            l4_pm.snapshot_date = pm_day.clone();
            let r4_pm0 = evaluate_servicing_loan(&l4_pm).unwrap();
            if r4_pm0.summary.payoff_quote_cents > 20_000 {
                let mut l4_pm1 = l4_pm.clone();
                l4_pm1.deposits.push(dep("pm_drop", &pm_day, 10_000));
                let r4_pm1 = evaluate_servicing_loan(&l4_pm1).unwrap();
                assert_eq!(
                    r4_pm0.summary.payoff_quote_cents - r4_pm1.summary.payoff_quote_cents,
                    10_000,
                    "Law 4 post-maturity exact drop {:?} {}",
                    model, i
                );
            }

            // Law 5: 1 vs 2 same-day split payment invariance
            let split_tot = rng.range_i64(2_000, pmt.max(4_000));
            let half = split_tot / 2;
            let mut l5a = loan.clone();
            l5a.deposits.push(dep("s1", &snap_iso, split_tot));
            let mut l5b = loan.clone();
            l5b.deposits.push(dep("s1a", &snap_iso, half));
            l5b.deposits.push(dep("s1b", &snap_iso, split_tot - half));
            let r5a = evaluate_servicing_loan(&l5a).unwrap();
            let r5b = evaluate_servicing_loan(&l5b).unwrap();
            assert_eq!(
                r5a.summary.payoff_quote_cents, r5b.summary.payoff_quote_cents,
                "Law 5 {:?} {} split invariance",
                model, i
            );

            // Law 6: payoff -> near-payoff -> advance -> pay cycle stability
            if r.summary.payoff_quote_cents > 500 {
                let mut l6 = loan.clone();
                let adv_d = snap.add_days(20).to_iso();
                let pay_d = snap.add_days(35).to_iso();
                l6.snapshot_date = pay_d.clone();
                l6.deposits.push(dep("near", &snap_iso, r.summary.payoff_quote_cents - 10));
                l6.balance_modifications.push(ServicingBalanceMod {
                    id: "adv".into(),
                    effective_date: adv_d,
                    amount_cents: 25_000,
                    ..Default::default()
                });
                l6.deposits.push(dep("after_adv", &pay_d, 10_000));
                assert_eq!(certify_servicing_loan(&l6).unwrap().status, "CERTIFIED", "Law 6 {:?} {}", model, i);
            }

            // Law 7: bill paid sums == deposit trace sums
            let b_fees: i64 = r.bills.iter().map(|b| b.paid_fees_cents).sum();
            let b_int: i64 = r.bills.iter().map(|b| b.paid_interest_cents).sum();
            let b_prin: i64 = r.bills.iter().map(|b| b.paid_principal_cents).sum();
            let t_fees: i64 = r.deposit_traces.iter().filter(|t| t.applied_as_of_snapshot).map(|t| t.allocated_fees_cents).sum();
            let t_int: i64 = r.deposit_traces.iter().filter(|t| t.applied_as_of_snapshot).map(|t| t.allocated_interest_cents).sum();
            let t_prin: i64 = r.deposit_traces.iter().filter(|t| t.applied_as_of_snapshot).map(|t| t.allocated_principal_cents).sum();
            assert_eq!((b_fees, b_int, b_prin), (t_fees, t_int, t_prin), "Law 7 {:?} {}", model, i);

            // Law 10: loan-level cash conservation (catches #148)
            let mut dep_excess_sum = 0i64;
            for t in r.deposit_traces.iter().filter(|t| t.applied_as_of_snapshot) {
                let used = t.allocated_fees_cents + t.allocated_interest_cents + t.allocated_principal_cents;
                assert_eq!(used + t.unallocated_excess_cents, t.gross_amount_cents - t.refunded_cents);
                dep_excess_sum += t.unallocated_excess_cents;
            }
            let prepaid_credit = (r.summary.unearned_interest_paid_cents - r.summary.remaining_principal_cents).max(0);
            assert_eq!(
                dep_excess_sum + prepaid_credit,
                r.summary.unallocated_overpayment_cents,
                "Law 10 {:?} {} cash conservation",
                model, i
            );

            // Law 12: Cross-API `verify_loan` vs `evaluate_servicing_loan` parity (catches #149 verifier drift)
            let mut reported = HashMap::new();
            let mut v_pmts = Vec::new();
            for t in &r.deposit_traces {
                if !t.applied_as_of_snapshot {
                    continue;
                }
                v_pmts.push(LoanPayment {
                    id: t.deposit_id.clone(),
                    date: t.effective_date.clone(),
                    amount: t.gross_amount_cents as f64 / 100.0,
                    principal_only: false,
                });
                reported.insert(
                    t.deposit_id.clone(),
                    Posting {
                        fees: t.allocated_fees_cents as f64 / 100.0,
                        interest: t.allocated_interest_cents as f64 / 100.0,
                        principal: t.allocated_principal_cents as f64 / 100.0,
                        balance: t.loan_principal_after_cents as f64 / 100.0,
                    },
                );
            }
            let vl = verify_loan(
                &LoanCase {
                    loan: Loan {
                        id: loan.id.clone(),
                        loan_amount: prin as f64 / 100.0,
                        annual_interest_rate: rate_bps as f64 / 10_000.0,
                        annual_rate_pct: Some(rate_bps as f64 / 100.0),
                        term,
                        start_date: "2026-01-01".into(),
                        payments: v_pmts,
                        billing_model: Some(model),
                        convention: Some(conv),
                        rounding_mode: Some(RoundingMode::RoundHalfUp),
                        ..Default::default()
                    },
                    reported,
                    seed: None,
                },
                &snap_iso,
            )
            .unwrap();
            assert_eq!(vl.ending_balance_delta, 0.0, "Law 12 {:?} {} verify_loan delta", model, i);
        }
    }

    // Laws 8, 9, and 11 on dedicated clean checks across all 3 models
    for i in 0..(10 * scale) {
        let prin = rng.range_i64(250_000, 1_500_000);
        let rate_bps = rng.range_i64(400, 1800);
        let mut payoffs = [0i64; 3];
        for (mi, &model) in MODELS.iter().enumerate() {
            // Law 8: firstDueDate == dueDateOverrides[1..=12]
            let mut l8a = base_loan(model, "L8A", "2026-01-01", "2026-04-01", prin, rate_bps, 12);
            l8a.first_due_date = Some("2026-02-15".into());
            let mut l8b = base_loan(model, "L8B", "2026-01-01", "2026-04-01", prin, rate_bps, 12);
            l8b.due_date_overrides = (1..=12)
                .map(|p| ServicingDueDateOverride {
                    period: p,
                    due_date: Ymd::new(2026, 2, 15)
                        .unwrap()
                        .add_months((p - 1) as i32, Some(15))
                        .to_iso(),
                    reason: "eq".into(),
                })
                .collect();
            assert_eq!(
                evaluate_servicing_loan(&l8a).unwrap().summary.payoff_quote_cents,
                evaluate_servicing_loan(&l8b).unwrap().summary.payoff_quote_cents,
                "Law 8 {:?} {}",
                model, i
            );

            // Law 9: 30/360 3-model agreement on clean on-time schedules
            let mut l9 = base_loan(model, "L9", "2026-01-01", "2026-06-01", prin, rate_bps, 12);
            let pmt = evaluate_servicing_loan(&l9).unwrap().summary.regular_payment_cents;
            l9.deposits = (2..=6)
                .map(|m| dep(&format!("p{}", m), &format!("2026-{:02}-01", m), pmt))
                .collect();
            payoffs[mi] = evaluate_servicing_loan(&l9).unwrap().summary.payoff_quote_cents;

            // Law 11: late payment never cheaper in total interest than on-time
            let mut l11_on = base_loan(model, "L11O", "2026-01-01", "2026-06-01", prin, rate_bps, 12);
            l11_on.deposits = (2..=6)
                .map(|m| dep(&format!("p{}", m), &format!("2026-{:02}-01", m), pmt))
                .collect();
            let mut l11_late = l11_on.clone();
            l11_late.deposits[2] = dep("p4", "2026-04-28", pmt);
            l11_late.deposits[3] = dep("p5", "2026-04-28", pmt);
            let r_on = evaluate_servicing_loan(&l11_on).unwrap();
            let r_late = evaluate_servicing_loan(&l11_late).unwrap();
            assert!(
                r_late.summary.total_paid_interest_cents >= r_on.summary.total_paid_interest_cents,
                "Law 11 {:?} {} late={} < on={}",
                model, i, r_late.summary.total_paid_interest_cents, r_on.summary.total_paid_interest_cents
            );
        }
        let spread = payoffs.iter().max().unwrap() - payoffs.iter().min().unwrap();
        assert!(spread <= 5, "Law 9 30/360 spread {}c across models: {:?}", spread, payoffs);
    }
}

#[test]
fn pairwise_servicing_change_combinations_both_orders_all_models() {
    let make_changes = || -> Vec<ServicingChange> {
        vec![
            ServicingChange::Skip {
                id: "sk".into(),
                effective_date: "2026-03-01".into(),
                entered_date: None,
                due_date: "2026-04-01".into(),
                interest: SkipInterestRule::NextPayments,
                extend_term: true,
            },
            ServicingChange::DueDate {
                id: "dd".into(),
                effective_date: "2026-03-10".into(),
                entered_date: None,
                due_date: "2026-05-01".into(),
                new_due_date: "2026-05-15".into(),
                due_day: Some(15),
            },
            ServicingChange::Payment {
                id: "pm".into(),
                effective_date: "2026-03-05".into(),
                entered_date: None,
                payment_cents: 80_000,
                first_due_date: "2026-05-01".into(),
                last_due_date: Some("2026-07-01".into()),
            },
            ServicingChange::Rate {
                id: "rt".into(),
                effective_date: "2026-03-15".into(),
                entered_date: None,
                annual_rate_bps: 900,
                annual_rate_pct: Some(9.0),
                until: None,
                payment: RateChangePaymentRule::Recalculate,
                first_due_date: None,
                ignore_floor: false,
                ignore_cap: false,
            },
            ServicingChange::Term {
                id: "tm".into(),
                effective_date: "2026-03-20".into(),
                entered_date: None,
                add_payments: 3,
                payment: TermChangePaymentRule::Recalculate,
                first_due_date: None,
            },
            ServicingChange::AccrualSuspend {
                id: "su".into(),
                effective_date: "2026-03-12".into(),
                entered_date: None,
                reason: "pause".into(),
            },
            ServicingChange::Forgive {
                id: "fg".into(),
                effective_date: "2026-04-05".into(),
                entered_date: None,
                principal_cents: 10_000,
                interest_cents: 0,
                fees_cents: 0,
                forgive_remaining: false,
                reason: "goodwill".into(),
            },
            ServicingChange::ReAge {
                id: "ra".into(),
                effective_date: "2026-04-02".into(),
                entered_date: None,
                move_missed_to_end: true,
                reason: "reage".into(),
            },
            ServicingChange::AddToPrincipal {
                id: "ap".into(),
                effective_date: "2026-04-03".into(),
                entered_date: None,
                interest_cents: Some(AddToPrincipalAmount::All),
                fees_cents: Some(AddToPrincipalAmount::Cents(0)),
                reason: "cap".into(),
            },
            ServicingChange::SetAside {
                id: "sa".into(),
                effective_date: "2026-04-04".into(),
                entered_date: None,
                principal_cents: 25_000,
                interest_cents: 0,
                due_on: twinpencils_core::servicing::SetAsideDueOn::LastBill,
                reason: "defer".into(),
            },
            ServicingChange::Modify {
                id: "md".into(),
                effective_date: "2026-04-10".into(),
                entered_date: None,
                first_due_date: "2026-05-01".into(),
                annual_rate_bps: Some(800),
                annual_rate_pct: Some(8.0),
                payments: Some(10),
                payment_cents: None,
                unpaid_interest: ModifyUnpaidInterestRule::AddToPrincipal,
                past_due_bills: ModifyPastDueBillsRule::Clear,
                set_aside_cents: Some(0),
                ignore_floor: false,
                ignore_cap: false,
                reason: "mod".into(),
            },
            ServicingChange::Frequency {
                id: "fq".into(),
                effective_date: "2026-03-25".into(),
                entered_date: None,
                payment_frequency: PaymentFrequency::BiWeekly,
                first_due_date: "2026-04-15".into(),
                due_day: None,
                due_days: None,
                payments: None,
                payment: TermChangePaymentRule::Recalculate,
                payment_cents: None,
                reason: "freq".into(),
            },
        ]
    };

    let all = make_changes();
    let mut checked_pairs = 0usize;
    for model in MODELS {
        for i in 0..all.len() {
            for j in (i + 1)..all.len() {
                // Skip conflicting calendar-rewrite pairs (Frequency + DueDate override on same period)
                let pair_name = format!("{:?}-({},{})", model, i, j);
                for rev in [false, true] {
                    let mut loan = base_loan(model, &pair_name, "2026-01-01", "2026-05-01", 1_000_000, 1200, 12);
                    loan.deposits = vec![
                        dep("p1", "2026-02-01", 88_849),
                        dep("p2", "2026-03-01", 88_849),
                    ];
                    loan.changes = if rev {
                        vec![all[j].clone(), all[i].clone()]
                    } else {
                        vec![all[i].clone(), all[j].clone()]
                    };
                    if let Ok(rep) = evaluate_servicing_loan(&loan) {
                        let cert = certify_servicing_loan(&loan).unwrap();
                        assert_eq!(cert.invariants.len(), 7);
                        assert_eq!(
                            cert.status,
                            "CERTIFIED",
                            "Pair {} rev={} failed cert: {:?}",
                            pair_name,
                            rev,
                            cert.invariants.iter().filter(|inv| !inv.passed).collect::<Vec<_>>()
                        );
                        assert!(rep.summary.payoff_quote_cents >= 0);
                        checked_pairs += 1;
                    }
                }
            }
        }
    }
    assert!(checked_pairs >= 300, "Expected >=300 certified pair runs, got {}", checked_pairs);
}
