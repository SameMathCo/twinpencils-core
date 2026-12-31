//! Comprehensive regression and feature tests for v0.11.0:
//! - #148: AMORTIZED post-maturity `applyTo` overpayment conservation + `INV_CASH_CONSERVATION` tamper-killer
//! - #149: MOB overdue + next-bill same-day catch-up + `verify_loan` parity + 300-loan sweeps
//! - #147: Forward-dated `CASH_REFUND` (default), `is_adhoc_refund`, `BACKDATED_REVERSAL`, same-day neutrality, 900-loan sweep
//! - #145 Small #2, #8, #11, #18, #19, #20, #21, #22, #23 + contract tests for #3, #5 (#86), #7, #12
//! - #145 Missing #2-#8 (`ignore_floor`/`ignore_cap`, `lateFeeRule` holiday calendars, `origination_fee_rebate_method`,
//!   `ServicingChange::Frequency`, `planned_at_origination` multi-advance TILA APR, `infer_rounding_policy_with_options`,
//!   `DsiInterestRoundingRule::KeepFraction` incl. Halle's exact $33,427.86 loan)
//! - Nice-to-have #5: `INV_PAYOFF_CONSERVATION` day-by-day accrual sanity tamper-killer + strict 7-invariant count

use std::collections::HashMap;
use twinpencils_core::calendar::DayCountConvention;
use twinpencils_core::date::Ymd;
use twinpencils_core::dsi::{replay_dsi_loan, DsiInput, DsiInterestRoundingRule, DsiReceipt};
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::rounding::{infer_rounding_policy_with_options, RoundingMode};
use twinpencils_core::servicing::{
    evaluate_servicing_loan, evaluate_servicing_portfolio_with_options, AllocationStrategy, BillingModel,
    LateFeeCalcMode, OriginationFeeRebateMethod, PaymentFrequency, RefundMode, ServicingBalanceMod, ServicingChange,
    ServicingDeposit, ServicingDueDateOverride, ServicingFeeItem, ServicingLateFeeCalculation,
    ServicingLateFeeRule, ServicingLoanInput, ServicingPortfolioOptions, ServicingRateOverride,
    ServicingRefund, ServicingReportSection, TermChangePaymentRule,
};
use twinpencils_core::timing::HolidayCalendar;
use twinpencils_core::verify::{verify_loan, Loan, LoanCase, LoanPayment, Posting};

struct Rng(u64);
impl Rng {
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

fn base_10k(model: BillingModel, snapshot: &str) -> ServicingLoanInput {
    ServicingLoanInput {
        id: "L-10K".into(),
        name: "10k 12% 12m".into(),
        start_date: "2026-01-01".into(),
        snapshot_date: snapshot.into(),
        principal_cents: 1_000_000,
        annual_rate_pct: Some(12.0),
        term_months: 12,
        billing_model: model,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::Thirty360,
        rounding_mode: RoundingMode::RoundHalfUp,
        ..Default::default()
    }
}

fn pay(id: &str, date: &str, amount_cents: i64) -> ServicingDeposit {
    ServicingDeposit {
        id: id.into(),
        effective_date: date.into(),
        amount_cents,
        active: true,
        ..Default::default()
    }
}

fn pay_apply(id: &str, date: &str, amount_cents: i64, apply_to: &[&str]) -> ServicingDeposit {
    ServicingDeposit {
        id: id.into(),
        effective_date: date.into(),
        amount_cents,
        active: true,
        apply_to: apply_to.iter().map(|s| (*s).to_string()).collect(),
        ..Default::default()
    }
}

fn assert_certified_7(loan: &ServicingLoanInput, label: &str) {
    let cert = certify_servicing_loan(loan)
        .unwrap_or_else(|e| panic!("{} certify error: {}", label, e));
    assert_eq!(
        cert.invariants.len(),
        7,
        "{} expected strictly 7 invariants, got {}",
        label,
        cert.invariants.len()
    );
    assert_eq!(
        cert.status,
        "CERTIFIED",
        "{} cert failed: {:?}",
        label,
        cert.invariants.iter().filter(|i| !i.passed).collect::<Vec<_>>()
    );
}

#[test]
fn issue_148_exact_post_maturity_table_sweep_and_tamper_killer() {
    let expected = [
        (BillingModel::DailySimpleInterest, 33_937i64),
        (BillingModel::MonthlyOnBalance, 33_936i64),
        (BillingModel::Amortized, 39_093i64),
    ];
    for (model, exp_overpay) in expected {
        let sched = evaluate_servicing_loan(&base_10k(model, "2026-01-01")).unwrap();
        let mut deps: Vec<ServicingDeposit> = sched
            .bills
            .iter()
            .take(8)
            .enumerate()
            .map(|(i, b)| pay(&format!("p{}", i + 1), &b.due_date, b.total_due_cents))
            .collect();
        deps.push(pay_apply("io", "2027-01-20", 50_000, &["INTEREST"]));

        let mut l1 = base_10k(model, "2027-01-20");
        l1.deposits = deps.clone();
        let r1 = evaluate_servicing_loan(&l1).unwrap();
        assert_eq!(
            r1.summary.unallocated_overpayment_cents, exp_overpay,
            "#148 {:?} overpay after applyTo INTEREST",
            model
        );
        assert_certified_7(&l1, &format!("#148-{:?}-1", model));

        deps.push(pay("rest", "2027-01-20", r1.summary.payoff_quote_cents));
        let mut l2 = base_10k(model, "2027-01-20");
        l2.deposits = deps;
        let r2 = evaluate_servicing_loan(&l2).unwrap();
        assert_eq!(r2.summary.payoff_quote_cents, 0, "#148 {:?} rest payoff", model);
        assert_eq!(
            r2.summary.unallocated_overpayment_cents, exp_overpay,
            "#148 {:?} rest overpay",
            model
        );
        assert_certified_7(&l2, &format!("#148-{:?}-2", model));

        // Explicit INV_CASH_CONSERVATION tamper-killer: dropping unallocated_overpayment_cents must fail cert!
        let mut tampered = r1.clone();
        tampered.summary.unallocated_overpayment_cents = 0;
        let t_cert = verify_servicing_report_invariants(&l1, &tampered).unwrap();
        assert_eq!(t_cert.invariants.len(), 7);
        assert_eq!(t_cert.status, "INVARIANT_FAILED");
        assert!(
            !t_cert
                .invariants
                .iter()
                .find(|i| i.id == "INV_CASH_CONSERVATION")
                .unwrap()
                .passed,
            "Tampered unallocatedOverpaymentCents must fail INV_CASH_CONSERVATION"
        );
    }

    // 300-loan randomized post-maturity sweep across all 3 models (100/model)
    let mut rng = Rng(0x0148_2026_1224);
    let models = [
        BillingModel::Amortized,
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
    ];
    let apply_choices: [&[&str]; 4] = [&["INTEREST"], &["PRINCIPAL"], &["FEES"], &["FEES", "INTEREST"]];
    for idx in 0..300 {
        let model = models[idx % 3];
        let prin = rng.range_i64(200_000, 2_000_000);
        let rate_pct = rng.range_i64(300, 2400) as f64 / 100.0;
        let paid_n = rng.range_usize(1, 10);
        let mut loan = base_10k(model, "2026-01-01");
        loan.id = format!("I148-SWEEP-{}", idx);
        loan.principal_cents = prin;
        loan.annual_rate_pct = Some(rate_pct);
        let sched = evaluate_servicing_loan(&loan).unwrap();
        let mut deps: Vec<ServicingDeposit> = sched
            .bills
            .iter()
            .take(paid_n)
            .enumerate()
            .map(|(i, b)| pay(&format!("p{}", i), &b.due_date, b.total_due_cents))
            .collect();
        let after_d = Ymd::parse("2027-01-01")
            .unwrap()
            .add_days(rng.range_i64(1, 60))
            .to_iso();
        let amt = rng.range_i64(10_000, 300_000);
        let apply_to = apply_choices[rng.range_usize(0, apply_choices.len() - 1)];
        deps.push(pay_apply("pm", &after_d, amt, apply_to));
        loan.snapshot_date = after_d;
        loan.deposits = deps;

        let rep = evaluate_servicing_loan(&loan).unwrap();
        let trace_excess: i64 = rep
            .deposit_traces
            .iter()
            .filter(|t| t.applied_as_of_snapshot)
            .map(|t| t.unallocated_excess_cents)
            .sum();
        assert_eq!(
            trace_excess, rep.summary.unallocated_overpayment_cents,
            "#148 sweep {} {:?}",
            idx, model
        );
        assert_certified_7(&loan, &format!("#148-sweep-{}", idx));
    }
}

#[test]
fn issue_149_exact_four_row_table_verify_loan_parity_and_sweeps() {
    let bill = 88_849i64;
    let cases: [(&str, Vec<ServicingDeposit>); 4] = [
        ("both on time", vec![pay("a", "2026-04-01", bill), pay("m", "2026-05-01", bill)]),
        ("both on 04-29 two pmts", vec![pay("a", "2026-04-29", bill), pay("m", "2026-04-29", bill)]),
        ("both on 04-29 one pmt", vec![pay("am", "2026-04-29", bill * 2)]),
        ("04-28 and 04-29", vec![pay("a", "2026-04-28", bill), pay("m", "2026-04-29", bill)]),
    ];
    for (label, mid) in cases {
        let mut loan = base_10k(BillingModel::MonthlyOnBalance, "2026-06-01");
        loan.id = format!("I149-{}", label.replace(' ', "_"));
        loan.deposits = vec![pay("f", "2026-02-01", bill), pay("mar", "2026-03-01", bill)];
        loan.deposits.extend(mid);
        loan.deposits.push(pay("jun", "2026-06-01", bill));

        let rep = evaluate_servicing_loan(&loan).unwrap();
        assert_eq!(rep.summary.total_paid_interest_cents, 42_036, "#149 {} interest", label);
        assert_eq!(rep.summary.payoff_quote_cents, 597_791, "#149 {} payoff", label);
        assert_certified_7(&loan, &format!("#149-{}", label));

        // Verify independent `verify_loan` agrees to the cent on every payment row!
        let mut reported = HashMap::new();
        let mut payments = Vec::new();
        for t in &rep.deposit_traces {
            payments.push(LoanPayment {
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
                    loan_amount: 10_000.0,
                    annual_interest_rate: 0.12,
                    annual_rate_pct: Some(12.0),
                    term: 12,
                    start_date: "2026-01-01".into(),
                    payments,
                    billing_model: Some(BillingModel::MonthlyOnBalance),
                    convention: Some(DayCountConvention::Thirty360),
                    rounding_mode: Some(RoundingMode::RoundHalfUp),
                    ..Default::default()
                },
                reported,
                seed: None,
            },
            "2026-06-01",
        )
        .unwrap();
        assert_eq!(vl.ending_balance_delta, 0.0, "#149 {} verify_loan delta", label);
        assert!(
            vl.first_difference.is_none(),
            "#149 {} verify_loan first_diff={:?}",
            label,
            vl.first_difference
        );
    }

    // 300-loan late-never-cheaper-than-on-time sweep + 300-loan 1-vs-2 split invariance sweep
    let mut rng = Rng(0x0149_2026_1224);
    for idx in 0..300 {
        let prin = rng.range_i64(200_000, 3_000_000);
        let rate_bps = rng.range_i64(400, 2200);
        let term = rng.range_i64(8, 24) as u32;
        let mut base = base_10k(BillingModel::MonthlyOnBalance, "2026-01-01");
        base.id = format!("I149-LATE-{}", idx);
        base.principal_cents = prin;
        base.annual_rate_pct = None;
        base.annual_rate_bps = rate_bps;
        base.term_months = term;
        let pmt = evaluate_servicing_loan(&base).unwrap().summary.regular_payment_cents;
        let days_before = rng.range_i64(1, 14);
        let catchup_date = Ymd::new(2026, 5, 1).unwrap().add_days(-days_before).to_iso();

        let mut on_time = base.clone();
        on_time.snapshot_date = "2026-06-01".into();
        on_time.deposits = vec![
            pay("1", "2026-02-01", pmt),
            pay("2", "2026-03-01", pmt),
            pay("3", "2026-04-01", pmt),
            pay("4", "2026-05-01", pmt),
            pay("5", "2026-06-01", pmt),
        ];
        let r_on = evaluate_servicing_loan(&on_time).unwrap();

        let mut late_2 = on_time.clone();
        late_2.deposits[2] = pay("3", &catchup_date, pmt);
        late_2.deposits[3] = pay("4", &catchup_date, pmt);
        let r_l2 = evaluate_servicing_loan(&late_2).unwrap();

        let mut late_1 = on_time.clone();
        late_1.deposits = vec![
            pay("1", "2026-02-01", pmt),
            pay("2", "2026-03-01", pmt),
            pay("34", &catchup_date, pmt * 2),
            pay("5", "2026-06-01", pmt),
        ];
        let r_l1 = evaluate_servicing_loan(&late_1).unwrap();

        assert!(
            r_l2.summary.total_paid_interest_cents >= r_on.summary.total_paid_interest_cents
                && r_l2.summary.payoff_quote_cents >= r_on.summary.payoff_quote_cents,
            "#149 late_2 cheaper than on_time at idx={}: l2=({}, {}) on=({}, {})",
            idx,
            r_l2.summary.total_paid_interest_cents,
            r_l2.summary.payoff_quote_cents,
            r_on.summary.total_paid_interest_cents,
            r_on.summary.payoff_quote_cents
        );
        assert_eq!(
            r_l1.summary.payoff_quote_cents, r_l2.summary.payoff_quote_cents,
            "#149 1-vs-2 split mismatch at idx={}",
            idx
        );
        assert_certified_7(&late_2, &format!("#149-late2-{}", idx));
        assert_certified_7(&late_1, &format!("#149-late1-{}", idx));
    }
}

#[test]
fn issue_147_examples_a_b_adhoc_backdated_and_900_loan_sweep() {
    let paid3 = || {
        vec![
            pay("p0", "2026-02-01", 88_849),
            pay("p1", "2026-03-01", 88_849),
            pay("p2", "2026-04-01", 88_849),
        ]
    };
    let payoff_with_refund = |rf_date: Option<&str>, mode: RefundMode| {
        let mut d = paid3();
        let mut big = pay("big", "2026-05-01", 768_691);
        if let Some(rd) = rf_date {
            big.refunds.push(ServicingRefund {
                id: "rf1".into(),
                effective_date: rd.into(),
                amount_cents: 700_000,
                mode,
                ..Default::default()
            });
        }
        d.push(big);
        d
    };

    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        // Example A: 06-30 still paid off; 07-01 owes exactly $7,000.00, 0 days late;
        // 08-01 owes $7,070.00 (07-01 refund), $7,140.00 (06-01 refund), $7,000.00 (08-01 refund).
        let mut a_pre = base_10k(model, "2026-06-30");
        a_pre.deposits = payoff_with_refund(Some("2026-07-01"), RefundMode::CashRefund);
        let r_pre = evaluate_servicing_loan(&a_pre).unwrap();
        assert_eq!(r_pre.summary.payoff_quote_cents, 0);
        assert_eq!(r_pre.highlights.days_past_due, 0);

        for (rf_d, snap_d, exp_po, exp_dpd) in [
            ("2026-07-01", "2026-07-01", 700_000i64, 0i64),
            ("2026-07-01", "2026-08-01", 707_000i64, 0i64),
            ("2026-06-01", "2026-08-01", 714_000i64, 31i64),
            ("2026-08-01", "2026-08-01", 700_000i64, 0i64),
        ] {
            let mut l = base_10k(model, snap_d);
            l.deposits = payoff_with_refund(Some(rf_d), RefundMode::CashRefund);
            let r = evaluate_servicing_loan(&l).unwrap();
            assert_eq!(
                r.summary.payoff_quote_cents, exp_po,
                "#147 ExA {:?} rf={} snap={}",
                model, rf_d, snap_d
            );
            assert_eq!(
                r.highlights.days_past_due, exp_dpd,
                "#147 ExA {:?} rf={} snap={} days late",
                model, rf_d, snap_d
            );
            assert_certified_7(&l, &format!("#147-ExA-{:?}-{}-{}", model, rf_d, snap_d));
        }

        // Example B: double March payment, second refunded 2026-04-15.
        // Note: MOB split-day exact accrual yields $8,525.53 (matching DSI, 0 extra interest for Apr 1-14).
        let exp_b = match model {
            BillingModel::DailySimpleInterest | BillingModel::MonthlyOnBalance => 852_553i64,
            BillingModel::Amortized => 853_481i64,
        };
        let mut lb = base_10k(model, "2026-04-15");
        lb.deposits = vec![
            pay("p0", "2026-02-01", 88_849),
            pay("p1", "2026-03-01", 88_849),
            ServicingDeposit {
                id: "twice".into(),
                effective_date: "2026-03-01".into(),
                amount_cents: 88_849,
                active: true,
                refunds: vec![ServicingRefund {
                    id: "twice-back".into(),
                    effective_date: "2026-04-15".into(),
                    amount_cents: 88_849,
                    ..Default::default()
                }],
                ..Default::default()
            },
        ];
        let rb = evaluate_servicing_loan(&lb).unwrap();
        assert_eq!(rb.summary.payoff_quote_cents, exp_b, "#147 ExB {:?}", model);
        assert_eq!(rb.highlights.days_past_due, 0, "#147 ExB {:?} no false late", model);
        assert_certified_7(&lb, &format!("#147-ExB-{:?}", model));

        // Standalone isAdhocRefund: true works identically across all 3 models.
        let mut lad = base_10k(model, "2026-07-01");
        lad.deposits = payoff_with_refund(None, RefundMode::CashRefund);
        lad.deposits.push(ServicingDeposit {
            id: "adhoc-back".into(),
            effective_date: "2026-07-01".into(),
            amount_cents: 700_000,
            active: true,
            is_adhoc_refund: true,
            ..Default::default()
        });
        let rad = evaluate_servicing_loan(&lad).unwrap();
        assert_eq!(rad.summary.payoff_quote_cents, 700_000, "#147 adhoc {:?}", model);
        assert_eq!(rad.summary.total_refunded_cents, 700_000, "#147 adhoc refunded {:?}", model);
        assert_certified_7(&lad, &format!("#147-adhoc-{:?}", model));
    }

    // Backdated reversal explicitly retains historical reversal behavior (714,000 in DSI).
    let mut l_back = base_10k(BillingModel::DailySimpleInterest, "2026-07-01");
    l_back.deposits = payoff_with_refund(Some("2026-07-01"), RefundMode::BackdatedReversal);
    let r_back = evaluate_servicing_loan(&l_back).unwrap();
    assert_eq!(r_back.summary.payoff_quote_cents, 714_000);
    assert_certified_7(&l_back, "#147-backdated");

    // Same-day refund neutrality (rd == dep_eff -> 0-day netting).
    let mut l_same = base_10k(BillingModel::DailySimpleInterest, "2026-05-15");
    l_same.deposits = paid3();
    l_same.deposits.push(ServicingDeposit {
        id: "same".into(),
        effective_date: "2026-05-01".into(),
        amount_cents: 50_000,
        active: true,
        refunds: vec![ServicingRefund {
            id: "rf-same".into(),
            effective_date: "2026-05-01".into(),
            amount_cents: 20_000,
            ..Default::default()
        }],
        ..Default::default()
    });
    let mut l_net = base_10k(BillingModel::DailySimpleInterest, "2026-05-15");
    l_net.deposits = paid3();
    l_net.deposits.push(pay("net", "2026-05-01", 30_000));
    assert_eq!(
        evaluate_servicing_loan(&l_same).unwrap().summary.payoff_quote_cents,
        evaluate_servicing_loan(&l_net).unwrap().summary.payoff_quote_cents
    );

    // 900-loan sweep (300/model): forward cash refund never increases days_past_due past its own date.
    let mut rng = Rng(0x0147_2026_1224);
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        for idx in 0..300 {
            let prin = rng.range_i64(250_000, 1_500_000);
            let rate_pct = rng.range_i64(300, 2000) as f64 / 100.0;
            let rf_months = rng.range_i64(1, 3) as usize;
            let rf_date = Ymd::new(2026, 4 + rf_months as u8, 1).unwrap().to_iso();
            let mut l_no_rf = base_10k(model, &rf_date);
            l_no_rf.id = format!("I147-{:?}-{}", model, idx);
            l_no_rf.principal_cents = prin;
            l_no_rf.annual_rate_pct = Some(rate_pct);
            let pmt = evaluate_servicing_loan(&l_no_rf).unwrap().summary.regular_payment_cents;
            let big_amt = if rng.chance(1, 2) { prin } else { pmt * 2 };
            let rf_amt = rng.range_i64(1_000, big_amt);
            l_no_rf.deposits = vec![
                pay("p1", "2026-02-01", pmt),
                pay("p2", "2026-03-01", pmt),
                pay("big", "2026-04-01", big_amt),
            ];
            let r_no_rf = evaluate_servicing_loan(&l_no_rf).unwrap();

            let mut l_rf = l_no_rf.clone();
            l_rf.deposits[2].refunds.push(ServicingRefund {
                id: "rf".into(),
                effective_date: rf_date.clone(),
                amount_cents: rf_amt,
                ..Default::default()
            });
            let r_rf = evaluate_servicing_loan(&l_rf).unwrap();
            assert!(
                r_rf.highlights.days_past_due <= r_no_rf.highlights.days_past_due,
                "#147 sweep {:?} {} false lateness: with_rf={} > without={}",
                model,
                idx,
                r_rf.highlights.days_past_due,
                r_no_rf.highlights.days_past_due
            );
            assert_certified_7(&l_rf, &format!("#147-sweep-{:?}-{}", model, idx));
        }
    }
}

#[test]
fn issue_145_small_items_and_documented_contracts() {
    let paid3 = vec![
        pay("p0", "2026-02-01", 88_849),
        pay("p1", "2026-03-01", 88_849),
        pay("p2", "2026-04-01", 88_849),
    ];

    // Small #2: advance dated on due date rolls to next bill in all 3 models
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        let mut l = base_10k(model, "2026-04-02");
        l.deposits = paid3.clone();
        l.balance_modifications.push(ServicingBalanceMod {
            id: "a".into(),
            effective_date: "2026-04-01".into(),
            amount_cents: 500_000,
            ..Default::default()
        });
        let r = evaluate_servicing_loan(&l).unwrap();
        assert_eq!(r.bills[2].total_due_cents, 88_849, "Small #2 {:?}", model);
        assert_eq!(r.summary.total_past_due_cents, 0, "Small #2 past due {:?}", model);
        assert_certified_7(&l, &format!("Small2-{:?}", model));
    }

    // Small #8: IO mid-month handoff preserves accrued stub
    for model in [BillingModel::DailySimpleInterest, BillingModel::Amortized] {
        let mut io = base_10k(model, "2026-03-16");
        io.interest_only_periods = 5;
        io.deposits = vec![
            pay("x", "2026-02-01", 10_000),
            pay("y", "2026-03-01", 10_000),
            pay_apply("z", "2026-03-15", 100_000, &["PRINCIPAL"]),
        ];
        let one = evaluate_servicing_loan(&io).unwrap();
        let april_one = one.bills.iter().find(|b| b.due_date == "2026-04-01").unwrap().total_due_cents;
        let mut ho = base_10k(model, "2026-03-16");
        ho.start_date = "2026-03-16".into();
        ho.interest_only_periods = 5;
        ho.opening = Some(one.closing_snapshot);
        let april_ho = evaluate_servicing_loan(&ho)
            .unwrap()
            .bills
            .iter()
            .find(|b| b.due_date == "2026-04-01")
            .unwrap()
            .total_due_cents;
        assert_eq!(april_ho, april_one, "Small #8 {:?} handoff", model);
    }

    // Small #11: `include: [Summary]` omits unrequested sections from serialized JSON
    let mut l11 = base_10k(BillingModel::Amortized, "2026-04-16");
    l11.deposits = paid3.clone();
    let port = evaluate_servicing_portfolio_with_options(
        &[l11],
        Some(&ServicingPortfolioOptions {
            include: Some(vec![ServicingReportSection::Summary]),
            certify: false,
        }),
    );
    let port_json = serde_json::to_value(&port).unwrap();
    let rep_obj = port_json["items"][0]["report"].as_object().unwrap();
    assert!(rep_obj.contains_key("summary"));
    assert!(!rep_obj.contains_key("bills"));
    assert!(!rep_obj.contains_key("tila"));
    assert!(!rep_obj.contains_key("closingSnapshot"));

    // Small #18 & #19: AMORTIZED payoff -> advance -> reopened bill & opening balance
    let mut po_loan = base_10k(BillingModel::Amortized, "2026-04-16");
    po_loan.deposits = paid3.clone();
    let po_amt = evaluate_servicing_loan(&po_loan).unwrap().summary.payoff_quote_cents;
    let mut l18 = base_10k(BillingModel::Amortized, "2027-02-10");
    l18.deposits = paid3.clone();
    l18.deposits.push(pay("po", "2026-04-16", po_amt));
    l18.balance_modifications.push(ServicingBalanceMod {
        id: "a".into(),
        effective_date: "2026-05-31".into(),
        amount_cents: 50_000,
        ..Default::default()
    });
    let r18 = evaluate_servicing_loan(&l18).unwrap();
    let last_b = r18.bills.last().unwrap();
    assert_eq!(last_b.scheduled_principal_cents + last_b.scheduled_interest_cents, last_b.total_due_cents);
    assert_certified_7(&l18, "Small18");

    let mut l19 = base_10k(BillingModel::Amortized, "2026-05-16");
    l19.deposits = paid3.clone();
    l19.deposits.push(pay("po", "2026-04-16", po_amt));
    l19.balance_modifications.push(ServicingBalanceMod {
        id: "a".into(),
        effective_date: "2026-05-10".into(),
        amount_cents: 50_000,
        ..Default::default()
    });
    let r19 = evaluate_servicing_loan(&l19).unwrap();
    let june_b = r19.bills.iter().find(|b| b.due_date == "2026-06-01").unwrap();
    assert_eq!(june_b.opening_balance_cents, 0, "Small #19 reopened June opening before 05-10 advance");
    assert_eq!(june_b.balance_mod_cents, 50_000, "Small #19 reopened June balance_mod_cents");
    assert_certified_7(&l19, "Small19");

    // Small #20: payment slices match bill totals across IO overpayment moves
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        let mut l20 = base_10k(model, "2026-02-01");
        l20.interest_only_periods = 3;
        l20.deposits = vec![pay("x", "2026-02-01", 60_000)];
        let r20 = evaluate_servicing_loan(&l20).unwrap();
        let march = &r20.bills[1];
        let sl_sum: i64 = march.payments.iter().map(|s| s.total_cents).sum();
        assert_eq!(sl_sum, march.total_paid_cents, "Small #20 {:?}", model);
        assert_certified_7(&l20, &format!("Small20-{:?}", model));
    }

    // Small #21: duplicate due date rejected fail-closed
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        let mut l21 = base_10k(model, "2026-01-03");
        l21.start_date = "2025-10-31".into();
        l21.principal_cents = 600_000;
        l21.due_date_overrides = vec![ServicingDueDateOverride {
            period: 3,
            due_date: "2026-02-28".into(),
            reason: "dup".into(),
        }];
        assert!(evaluate_servicing_loan(&l21).is_err(), "Small #21 {:?} must error", model);
    }

    // Small #22: MOB post-maturity unused applyTo does not disturb accrual
    let eight: Vec<ServicingDeposit> = (0..8)
        .map(|i| pay(&format!("e{}", i), &format!("2026-{:02}-01", i + 2), 88_849))
        .collect();
    let mut l22a = base_10k(BillingModel::MonthlyOnBalance, "2027-01-30");
    l22a.deposits = eight.clone();
    let mut l22b = l22a.clone();
    l22b.deposits.push(pay_apply("f", "2027-01-20", 50_000, &["FEES"]));
    assert_eq!(
        evaluate_servicing_loan(&l22a).unwrap().summary.accrued_interest_to_snapshot_cents,
        evaluate_servicing_loan(&l22b).unwrap().summary.accrued_interest_to_snapshot_cents
    );
    assert_certified_7(&l22b, "Small22");

    // Small #23: AMORTIZED FEES-only payment never raids unopened future bills
    for model in [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ] {
        let mut l23 = base_10k(model, "2026-04-20");
        l23.fees_count_toward_delinquency = true;
        l23.per_term_fees = (1..=12)
            .map(|p| ServicingFeeItem {
                period: p,
                fee_cents: 1_500,
                label: "Service charge".into(),
                ..Default::default()
            })
            .collect();
        l23.deposits = paid3.iter().map(|d| pay(&d.id, &d.effective_date, 90_349)).collect();
        l23.deposits.push(pay_apply("f", "2026-04-15", 5_000, &["FEES"]));
        let r23 = evaluate_servicing_loan(&l23).unwrap();
        assert_eq!(r23.deposit_traces.last().unwrap().allocated_fees_cents, 0, "Small #23 {:?}", model);
        assert_eq!(r23.summary.unallocated_overpayment_cents, 5_000, "Small #23 excess {:?}", model);
        assert_certified_7(&l23, &format!("Small23-{:?}", model));
    }

    // Documented intentional contracts (#5 / #86 schedule length, #7 feesCountTowardDelinquency: false)
    let mut l5 = base_10k(BillingModel::Amortized, "2026-05-01");
    l5.deposits = paid3[..2].to_vec();
    l5.changes = vec![
        ServicingChange::ReAge {
            id: "r".into(),
            effective_date: "2026-05-01".into(),
            entered_date: None,
            move_missed_to_end: true,
            reason: String::new(),
        },
        ServicingChange::Term {
            id: "t".into(),
            effective_date: "2026-05-01".into(),
            entered_date: None,
            add_payments: 6,
            payment: TermChangePaymentRule::Keep,
            first_due_date: None,
        },
    ];
    let r5 = evaluate_servicing_loan(&l5).unwrap();
    assert_eq!(r5.bills.len(), 20, "#86 schedule length preserved (12 + 2 re-aged + 6 add)");

    let mut l7 = base_10k(BillingModel::Amortized, "2026-04-16");
    l7.per_term_fees = vec![ServicingFeeItem {
        period: 1,
        fee_cents: 2_500,
        label: "Service charge".into(),
        ..Default::default()
    }];
    let r7 = evaluate_servicing_loan(&l7).unwrap();
    assert_eq!(r7.bills[0].scheduled_fees_cents, 2_500);
    assert_eq!(r7.bills[0].total_due_cents, 88_849, "feesCountTowardDelinquency=false keeps fee outside bill totalDueCents");
}

#[test]
fn issue_145_missing_features_2_through_8_and_daily_sanity_killer() {
    // Missing #2: ignore_floor / ignore_cap
    let mut l_fl = base_10k(BillingModel::DailySimpleInterest, "2026-04-01");
    l_fl.rate_floor_bps = Some(800);
    l_fl.rate_cap_bps = Some(1500);
    l_fl.rate_overrides = vec![ServicingRateOverride {
        effective_date: "2026-02-01".into(),
        annual_rate_pct: Some(6.0),
        ignore_floor: true,
        ..Default::default()
    }];
    let r_fl = evaluate_servicing_loan(&l_fl).unwrap();
    assert_eq!(r_fl.bills[1].annual_rate_bps, 600, "ignore_floor bypasses 8% floor");
    assert_certified_7(&l_fl, "Missing2-ignore-floor");

    // Missing #3: lateFeeRule holiday_calendar + custom_holidays
    let mut l_hol = base_10k(BillingModel::Amortized, "2026-02-20");
    l_hol.start_date = "2026-01-06".into();
    l_hol.late_fee_rule = Some(ServicingLateFeeRule {
        grace_days: 10,
        extend_grace_to_business_day: true,
        holiday_calendar: Some(HolidayCalendar::FederalReserve),
        custom_holidays: vec!["2026-02-17".into()],
        calculation: ServicingLateFeeCalculation {
            mode: LateFeeCalcMode::FlatCents,
            flat_cents: Some(2_500),
            ..Default::default()
        },
        max_occurrences_per_period: 1,
        anti_pyramiding: true,
        apply_to_loan: false,
        assess_on_skipped: false,
        assess_while_suspended: false,
    });
    let r_hol = evaluate_servicing_loan(&l_hol).unwrap();
    assert_eq!(r_hol.late_fees[0].last_grace_date, "2026-02-18", "skips Presidents Day 02-16 and custom holiday 02-17");

    // Missing #4: origination_fee_rebate_method (PRO_RATA_TIME & RULE_OF_78)
    for method in [
        OriginationFeeRebateMethod::ProRataTime,
        OriginationFeeRebateMethod::RuleOf78,
    ] {
        let mut lr = base_10k(BillingModel::DailySimpleInterest, "2026-04-01");
        lr.origination_fee_cents = 36_000;
        lr.origination_fee_rebate_method = method;
        lr.deposits = vec![
            pay("p1", "2026-02-01", 88_849),
            pay("p2", "2026-03-01", 88_849),
            pay("po", "2026-04-01", 1_100_000),
        ];
        let rr = evaluate_servicing_loan(&lr).unwrap();
        assert!(rr.summary.origination_fee_rebate_cents > 0, "Missing #4 {:?}", method);
        assert_certified_7(&lr, &format!("Missing4-{:?}", method));
    }

    // Missing #5: ServicingChange::Frequency
    for model in [
        BillingModel::Amortized,
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
    ] {
        let mut lfq = base_10k(model, "2026-05-01");
        lfq.deposits = vec![
            pay("p1", "2026-02-01", 88_849),
            pay("p2", "2026-03-01", 88_849),
        ];
        lfq.changes = vec![ServicingChange::Frequency {
            id: "fq1".into(),
            effective_date: "2026-03-15".into(),
            entered_date: None,
            payment_frequency: PaymentFrequency::BiWeekly,
            first_due_date: "2026-04-01".into(),
            due_day: None,
            due_days: None,
            payments: None,
            payment: TermChangePaymentRule::Recalculate,
            payment_cents: None,
            reason: "biweekly".into(),
        }];
        let rfq = evaluate_servicing_loan(&lfq).unwrap();
        assert!(rfq.bills.len() > 12, "Missing #5 {:?} expands schedule", model);
        assert_certified_7(&lfq, &format!("Missing5-{:?}", model));
    }

    // Missing #6: planned_at_origination includes second advance in TILA multi-advance APR
    let mut l_ma = base_10k(BillingModel::Amortized, "2026-01-01");
    l_ma.balance_modifications = vec![ServicingBalanceMod {
        id: "adv2".into(),
        effective_date: "2026-03-01".into(),
        amount_cents: 500_000,
        planned_at_origination: true,
        ..Default::default()
    }];
    let r_ma = evaluate_servicing_loan(&l_ma).unwrap();
    assert_eq!(r_ma.tila.amount_financed_cents, 1_500_000, "Missing #6 multi-advance amountFinanced");
    assert!((r_ma.tila.annual_percentage_rate_pct - 12.0).abs() < 0.05);

    // Missing #7: infer_rounding_policy_with_options accepts contract_payment_cents
    let inf = infer_rounding_policy_with_options(1_000_000, 1200, None, 12, &[10_000], Some(88_849)).unwrap();
    assert!(!inf.exact_matches.is_empty(), "Missing #7 exact match with contractPaymentCents");

    // Missing #8: KeepFraction on Halle's exact $33,427.86, 12.7%, ACTUAL_365, 24x$50 loan -> 0c drift!
    let mut small_pmts = Vec::new();
    let mut dsi_pmts = Vec::new();
    for i in 0..24 {
        let yr = 2024 + (i + 1) / 12;
        let mo = ((i + 1) % 12) + 1;
        let ds = format!("{:04}-{:02}-01", yr, mo);
        small_pmts.push(pay(&format!("m{}", i), &ds, 5_000));
        dsi_pmts.push(DsiReceipt {
            id: format!("m{}", i),
            date: ds,
            amount_cents: 5_000,
            principal_only: false,
        });
    }
    let mut kf0 = base_10k(BillingModel::DailySimpleInterest, "2026-01-01");
    kf0.start_date = "2024-01-01".into();
    kf0.principal_cents = 3_342_786;
    kf0.annual_rate_pct = Some(12.7);
    kf0.term_months = 60;
    kf0.convention = DayCountConvention::Actual365;
    kf0.interest_rounding_rule = DsiInterestRoundingRule::KeepFraction;
    let r_kf0 = evaluate_servicing_loan(&kf0).unwrap();

    let mut kf24 = kf0.clone();
    kf24.deposits = small_pmts;
    let r_kf24 = evaluate_servicing_loan(&kf24).unwrap();
    assert_eq!(
        r_kf24.summary.payoff_quote_cents + 24 * 5_000,
        r_kf0.summary.payoff_quote_cents,
        "Missing #8 KeepFraction exact 0-cent drift"
    );
    let dsi_rep = replay_dsi_loan(&DsiInput {
        start_date: "2024-01-01".into(),
        principal_cents: 3_342_786,
        annual_rate_bps: 1270,
        annual_rate_pct: Some(12.7),
        convention: DayCountConvention::Actual365,
        rounding_mode: RoundingMode::RoundHalfUp,
        interest_rounding_rule: DsiInterestRoundingRule::KeepFraction,
        payments: dsi_pmts,
        as_of: Some("2026-01-01".into()),
        ..Default::default()
    })
    .unwrap();
    assert_eq!(r_kf24.summary.payoff_quote_cents, dsi_rep.payoff_as_of_cents);
    assert_certified_7(&kf24, "Missing8-KeepFraction");

    // Nice-to-have #5 tamper-killer: wiping DSI interest must fail INV_PAYOFF_CONSERVATION while keeping 7 invariants
    let mut bad_int = r_kf24.clone();
    bad_int.summary.accrued_interest_to_snapshot_cents = 0;
    bad_int.summary.payoff_quote_cents = bad_int.summary.remaining_principal_cents + bad_int.summary.unpaid_fees_cents;
    let bad_cert = verify_servicing_report_invariants(&kf24, &bad_int).unwrap();
    assert_eq!(bad_cert.invariants.len(), 7);
    assert_eq!(bad_cert.status, "INVARIANT_FAILED");
    assert!(!bad_cert.invariants.iter().find(|i| i.id == "INV_PAYOFF_CONSERVATION").unwrap().passed);
}
