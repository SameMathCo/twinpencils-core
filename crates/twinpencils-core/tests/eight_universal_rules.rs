//! Issue #59: Eight Universal Rules on Random Loans across all 3 Billing Models.
//!
//! Runs 300 random loans per billing model (scaled by `TWINPENCILS_PROP_SCALE`) for every rule
//! and asserts 100% pass (zero violations) on every cell:
//!   1. Paying the quote closes the loan; 1¢ less leaves 1¢ owed.
//!   2. The past-due amount equals exactly what the borrower paid short (even with late fees paid).
//!   3. No perTermFees fee is collected before its bill opens.
//!   4. Stopping on any day and restarting from `closingSnapshot` changes nothing (<= 2¢ rounding).
//!   5. Forgiven interest is never collected later.
//!   6. Each value of `SKIP.interest` (`NEXT_PAYMENTS`, `NEXT_BILL`, `AT_END`, `WAIVED`) produces a distinct result.
//!   7. `verifyLoan` agrees with `evaluateServicingLoan` across all 3 billing models.
//!   8. `calculatePayoffQuote` and `replayDsiLoan` count the exact same days on every date pair.

use std::collections::{HashMap, HashSet};
use twinpencils_core::calendar::{calculate_payoff_quote, DayCountConvention};
use twinpencils_core::date::Ymd;
use twinpencils_core::dsi::{replay_dsi_loan, DsiInput};
use twinpencils_core::formal_proofs::certify_servicing_loan;
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{
    evaluate_servicing_loan, AllocationStrategy, BillingModel, DatedFeeKind, ServicingChange,
    ServicingDatedFee, ServicingDeposit, ServicingFeeItem, ServicingLoanInput, SkipInterestRule,
};
use twinpencils_core::verify::{verify_loan, Loan, LoanCase, LoanPayment, Posting};

struct Mulberry32 {
    seed: u32,
}

impl Mulberry32 {
    fn new(seed: u32) -> Self {
        Self { seed }
    }
    fn next_f64(&mut self) -> f64 {
        self.seed = self.seed.wrapping_add(0x6d2b_79f5);
        let mut t = (self.seed ^ (self.seed >> 15)).wrapping_mul(1 | self.seed);
        t = t.wrapping_add((t ^ (t >> 7)).wrapping_mul(61 | t)) ^ t;
        ((t ^ (t >> 14)) as f64) / 4_294_967_296.0
    }
    fn int(&mut self, a: i64, b: i64) -> i64 {
        a + (self.next_f64() * ((b - a + 1) as f64)).floor() as i64
    }
}

fn cases_per_model() -> usize {
    let scale: usize = std::env::var("TWINPENCILS_PROP_SCALE")
        .ok()
        .and_then(|s| s.parse().ok())
        .unwrap_or(1)
        .max(1);
    300 * scale.min(2) // 300 at scale=1, 600 at scale>=2 (14,400+ full rule checks)
}

fn make_loan(rng: &mut Mulberry32, model: BillingModel) -> (ServicingLoanInput, Vec<Ymd>, i64) {
    let principal_cents = rng.int(20, 400) * 10_000;
    let rate_bps = rng.int(600, 2900);
    let annual_rate_pct = (rate_bps as f64) / 100.0;
    let term_months = [12u32, 24, 36][rng.int(0, 2) as usize];
    let i = annual_rate_pct / 1200.0;
    let start_m = rng.int(1, 6) as u8;
    let start_d = rng.int(1, 28) as u8;
    let start = Ymd::new(2026, start_m, start_d).unwrap();
    let contract_pmt =
        ((principal_cents as f64 * i) / (1.0 - (1.0 + i).powi(-(term_months as i32)))).round() as i64;
    let due: Vec<Ymd> = (1..=term_months)
        .map(|k| start.add_months(k as i32, Some(start.day)))
        .collect();
    let loan = ServicingLoanInput {
        id: "L".into(),
        name: "L".into(),
        start_date: start.to_iso(),
        snapshot_date: start.to_iso(),
        principal_cents,
        annual_rate_bps: rate_bps,
        annual_rate_pct: Some(annual_rate_pct),
        term_months,
        contract_payment_cents: Some(contract_pmt),
        billing_model: model,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfUp,
        ..Default::default()
    };
    (loan, due, contract_pmt)
}

fn make_payments(dates: &[Ymd], amount_cents: i64) -> Vec<ServicingDeposit> {
    dates
        .iter()
        .enumerate()
        .map(|(k, d)| ServicingDeposit {
            id: format!("P{}", k + 1),
            effective_date: d.to_iso(),
            amount_cents,
            ..Default::default()
        })
        .collect()
}

#[test]
fn issue_59_all_eight_universal_rules_100_pct_across_all_models() {
    let n_cases = cases_per_model();
    let models = [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ];

    // Rule 1: Paying the quote closes the loan; 1¢ less leaves 1¢ owed
    for model in models {
        let mut rng = Mulberry32::new(1);
        for case_idx in 0..n_cases {
            let (mut loan, due, pmt) = make_loan(&mut rng, model);
            let n = rng.int(2, 8) as usize;
            let date = due[n - 1].add_days(rng.int(1, 27));
            let base_deps = make_payments(&due[..n], pmt);
            loan.snapshot_date = date.to_iso();
            loan.deposits = base_deps.clone();
            let quote = evaluate_servicing_loan(&loan).unwrap().summary.payoff_quote_cents;

            let mut full = loan.clone();
            full.deposits.push(ServicingDeposit {
                id: "PAYOFF".into(),
                effective_date: date.to_iso(),
                amount_cents: quote,
                ..Default::default()
            });
            let r_full = evaluate_servicing_loan(&full).unwrap();
            assert_eq!(
                r_full.summary.payoff_quote_cents, 0,
                "Rule 1 full payoff failed {:?} case {} (quote={})",
                model, case_idx, quote
            );
            assert!(r_full.highlights.is_paid_in_full);
            assert_eq!(certify_servicing_loan(&full).unwrap().status, "CERTIFIED");

            let mut short = loan.clone();
            short.deposits.push(ServicingDeposit {
                id: "PAYOFF".into(),
                effective_date: date.to_iso(),
                amount_cents: quote - 1,
                ..Default::default()
            });
            let r_short = evaluate_servicing_loan(&short).unwrap();
            assert_eq!(
                r_short.summary.payoff_quote_cents, 1,
                "Rule 1 1¢-under payoff failed {:?} case {} (quote={}, got={})",
                model, case_idx, quote, r_short.summary.payoff_quote_cents
            );
            assert!(!r_short.highlights.is_paid_in_full);
            assert_eq!(certify_servicing_loan(&short).unwrap().status, "CERTIFIED");
        }
    }

    // Rule 2: The past-due amount equals what the borrower paid short (even with late fee paid)
    for model in models {
        let mut rng = Mulberry32::new(1);
        for case_idx in 0..n_cases {
            let (mut loan, due, pmt) = make_loan(&mut rng, model);
            let n = rng.int(3, 8) as usize;
            let short = rng.int(1, 500);
            let fee = rng.int(10, 50) * 100;
            let mut deps = make_payments(&due[..n], pmt);
            deps[n - 2].amount_cents += fee;
            deps[n - 1].amount_cents -= short;
            loan.snapshot_date = due[n - 1].add_days(5).to_iso();
            loan.deposits = deps;
            loan.fees = vec![ServicingDatedFee {
                id: "F".into(),
                effective_date: due[n - 2].add_days(-14).to_iso(),
                entered_date: None,
                amount_cents: fee,
                kind: DatedFeeKind::Late,
                waived_date: None,
                label: String::new(),
                waive_entered_date: None,
                bill_due_date: None,
            }];
            let rep = evaluate_servicing_loan(&loan).unwrap();
            assert_eq!(
                rep.summary.total_past_due_cents, short,
                "Rule 2 failed {:?} case {} (expected short={}, got={})",
                model, case_idx, short, rep.summary.total_past_due_cents
            );
            assert_eq!(certify_servicing_loan(&loan).unwrap().status, "CERTIFIED");
        }
    }

    // Rule 3: No perTermFees fee is collected before its bill opens
    for model in models {
        let mut rng = Mulberry32::new(1);
        for case_idx in 0..n_cases {
            let (mut loan, due, pmt) = make_loan(&mut rng, model);
            let n = rng.int(2, 6) as usize;
            let fee_period = (n as i64 + rng.int(1, 4)) as u32;
            loan.snapshot_date = due[n - 1].add_days(3).to_iso();
            loan.deposits = make_payments(&due[..n], pmt);
            loan.per_term_fees = vec![ServicingFeeItem {
                period: fee_period,
                fee_cents: 2500,
                label: "Future fee".into(),
                ..Default::default()
            }];
            let rep = evaluate_servicing_loan(&loan).unwrap();
            assert!(
                rep.deposit_traces.iter().all(|t| t.allocated_fees_cents == 0),
                "Rule 3 failed {:?} case {}: early fee collected!",
                model,
                case_idx
            );
            assert_eq!(rep.summary.total_past_due_cents, 0);
            assert_eq!(certify_servicing_loan(&loan).unwrap().status, "CERTIFIED");
        }
    }

    // Rule 4: Stopping on any day and restarting from closingSnapshot changes nothing (<= 2¢ rounding)
    for model in models {
        let mut rng = Mulberry32::new(1);
        for case_idx in 0..n_cases {
            let (loan, due, pmt) = make_loan(&mut rng, model);
            let n = rng.int(2, 5) as usize;
            let stop = due[n - 1].add_days(rng.int(0, 27));
            let end = due[n + 1].add_days(1);
            let all = make_payments(&due[..n + 2], pmt);

            let mut part1 = loan.clone();
            part1.snapshot_date = stop.to_iso();
            part1.deposits = all[..n].to_vec();
            let snap = evaluate_servicing_loan(&part1).unwrap().closing_snapshot;

            let mut whole = loan.clone();
            whole.snapshot_date = end.to_iso();
            whole.deposits = all.clone();
            let a = evaluate_servicing_loan(&whole).unwrap().summary;

            let mut resumed = loan.clone();
            resumed.snapshot_date = end.to_iso();
            resumed.opening = Some(snap);
            resumed.deposits = all[n..].to_vec();
            let b = evaluate_servicing_loan(&resumed).unwrap().summary;

            assert!(
                a.remaining_principal_cents == b.remaining_principal_cents
                    && a.total_past_due_cents == b.total_past_due_cents
                    && a.total_past_due_cents <= a.payoff_quote_cents
                    && b.total_past_due_cents <= b.payoff_quote_cents,
                "Rule 4 failed {:?} case {} (stop={}): whole=(prin={}, pd={}) vs resumed=(prin={}, pd={})",
                model,
                case_idx,
                stop,
                a.remaining_principal_cents,
                a.total_past_due_cents,
                b.remaining_principal_cents,
                b.total_past_due_cents
            );
        }
    }

    // Rule 5: Forgiven interest is never collected later
    for model in models {
        let mut rng = Mulberry32::new(1);
        for case_idx in 0..n_cases {
            let (mut loan, due, pmt) = make_loan(&mut rng, model);
            let n = rng.int(2, 6) as usize;
            let interest_cents = rng.int(1, 100);
            loan.snapshot_date = due[n].to_iso();
            loan.deposits = make_payments(&due[..n + 1], pmt);

            let base_last = evaluate_servicing_loan(&loan)
                .unwrap()
                .deposit_traces
                .last()
                .unwrap()
                .allocated_interest_cents;

            let mut with_forgive = loan.clone();
            with_forgive.changes = vec![ServicingChange::Forgive {
                id: "F".into(),
                effective_date: due[n - 1].add_days(rng.int(5, 20)).to_iso(),
                entered_date: None,
                principal_cents: 0,
                interest_cents,
                fees_cents: 0,
                forgive_remaining: false,
                reason: String::new(),
            }];
            let forg_last = evaluate_servicing_loan(&with_forgive)
                .unwrap()
                .deposit_traces
                .last()
                .unwrap()
                .allocated_interest_cents;

            assert_eq!(
                base_last - forg_last,
                interest_cents,
                "Rule 5 failed {:?} case {}: base={} forg={} expected diff={}",
                model,
                case_idx,
                base_last,
                forg_last,
                interest_cents
            );
        }
    }

    // Rule 6: Each value of SKIP.interest gives a distinct result
    for model in models {
        let mut rng = Mulberry32::new(1);
        for case_idx in 0..n_cases {
            let (mut loan, due, pmt) = make_loan(&mut rng, model);
            let n = rng.int(2, 5) as usize;
            let paid_dates: Vec<Ymd> = due[..n + 3]
                .iter()
                .enumerate()
                .filter(|&(k, _)| k != n)
                .map(|(_, &d)| d)
                .collect();
            loan.snapshot_date = due[n + 2].to_iso();
            loan.deposits = make_payments(&paid_dates, pmt);

            let mut signatures: HashSet<String> = HashSet::new();
            for rule in [
                SkipInterestRule::NextPayments,
                SkipInterestRule::NextBill,
                SkipInterestRule::AtEnd,
                SkipInterestRule::Waived,
            ] {
                let mut l = loan.clone();
                l.changes = vec![ServicingChange::Skip {
                    id: "S".into(),
                    effective_date: due[n].add_days(-10).to_iso(),
                    entered_date: None,
                    due_date: due[n].to_iso(),
                    interest: rule,
                    extend_term: true,
                }];
                let r = evaluate_servicing_loan(&l).unwrap();
                let bill_totals: Vec<i64> = r.bills.iter().map(|b| b.total_due_cents).collect();
                let trace_ints: Vec<i64> = r.deposit_traces.iter().map(|t| t.allocated_interest_cents).collect();
                signatures.insert(format!("{:?}|{:?}", bill_totals, trace_ints));
            }
            assert_eq!(
                signatures.len(),
                4,
                "Rule 6 failed {:?} case {}: only {} distinct results across 4 SKIP.interest rules",
                model,
                case_idx,
                signatures.len()
            );
        }
    }

    // Rule 7: verifyLoan agrees with evaluateServicingLoan across all 3 models
    for model in models {
        let mut rng = Mulberry32::new(1);
        for case_idx in 0..n_cases {
            let (mut loan, due, pmt) = make_loan(&mut rng, model);
            let n = rng.int(3, 8) as usize;
            let k = rng.int(0, (n - 2) as i64) as usize;
            let as_of = due[n - 1].add_days(3);
            let mut deps = make_payments(&due[..n], pmt);
            deps[k].amount_cents -= rng.int(100, 2000);
            deps[k + 1].effective_date = due[k + 1].add_days(-7).to_iso();
            loan.snapshot_date = as_of.to_iso();
            loan.deposits = deps.clone();

            let rep = evaluate_servicing_loan(&loan).unwrap();
            let mut reported: HashMap<String, Posting> = HashMap::new();
            for t in &rep.deposit_traces {
                reported.insert(
                    t.deposit_id.clone(),
                    Posting {
                        fees: (t.allocated_fees_cents as f64) / 100.0,
                        interest: (t.allocated_interest_cents as f64) / 100.0,
                        principal: (t.allocated_principal_cents as f64) / 100.0,
                        balance: (t.loan_principal_after_cents as f64) / 100.0,
                    },
                );
            }
            let due_day = Ymd::parse(&loan.start_date).unwrap().day;
            let v_case = LoanCase {
                loan: Loan {
                    id: "L".into(),
                    loan_amount: (loan.principal_cents as f64) / 100.0,
                    annual_interest_rate: loan.annual_rate_pct.unwrap() / 100.0,
                    annual_rate_pct: None,
                    term: loan.term_months,
                    start_date: loan.start_date.clone(),
                    due_day: Some(due_day),
                    contract_payment_cents: loan.contract_payment_cents,
                    billing_model: Some(model),
                    convention: Some(loan.convention),
                    rounding_mode: Some(loan.rounding_mode),
                    payments: deps
                        .iter()
                        .map(|d| LoanPayment {
                            id: d.id.clone(),
                            date: d.effective_date.clone(),
                            amount: (d.amount_cents as f64) / 100.0,
                            principal_only: false,
                        })
                        .collect(),
                    ..Default::default()
                },
                reported,
                seed: None,
            };
            let verified = verify_loan(&v_case, &as_of.to_iso()).unwrap();
            assert!(
                verified.first_difference.is_none(),
                "Rule 7 failed {:?} case {}: {:?}",
                model,
                case_idx,
                verified.first_difference
            );
        }
    }

    // Rule 8: Every function counts the exact same days between two dates
    let ends = ["2026-05-31", "2026-07-31", "2026-08-31", "2026-10-31", "2026-12-31"];
    let convs = [
        DayCountConvention::Thirty360,
        DayCountConvention::Thirty360Us,
        DayCountConvention::Actual360,
        DayCountConvention::Actual365,
    ];
    let mut rng = Mulberry32::new(1);
    for case_idx in 0..(n_cases * 3) {
        let to = Ymd::parse(ends[rng.int(0, (ends.len() - 1) as i64) as usize]).unwrap();
        let from = to.add_days(-rng.int(1, 60));
        let conv = convs[rng.int(0, (convs.len() - 1) as i64) as usize];
        let quote = calculate_payoff_quote(
            10_000_000,
            3600,
            &from.to_iso(),
            &to.to_iso(),
            conv,
            RoundingMode::RoundHalfUp,
            0,
        )
        .unwrap()
        .accrued_interest_cents;
        let dsi = replay_dsi_loan(&DsiInput {
            start_date: from.to_iso(),
            principal_cents: 10_000_000,
            annual_rate_bps: 3600,
            convention: conv,
            rounding_mode: RoundingMode::RoundHalfUp,
            as_of: Some(to.to_iso()),
            ..Default::default()
        })
        .unwrap()
        .ending_unpaid_interest_cents;
        assert_eq!(
            quote, dsi,
            "Rule 8 failed case {} ({:?} {} -> {}): quote={} vs dsi={}",
            case_idx, conv, from, to, quote, dsi
        );
    }
}
