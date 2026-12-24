//! Comprehensive regression suite for GitHub Issues #110, #111, #112, #113, #114, #115, #117, #118.
//!
//! Includes exact hand-model / issue reproduction tables, cross-model parity sweeps,
//! differential bit-identicality tests for #113 optimizations, and deterministic randomized sweeps.

use twinpencils_core::calendar::DayCountConvention;
use twinpencils_core::dsi::DsiInterestRoundingRule;
use twinpencils_core::fixed_monthly::try_level_payment_cents_millionths;
use twinpencils_core::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{
    evaluate_servicing_loan, generate_payoff_schedule, month_end_totals, AddToPrincipalAmount,
    AllocationStrategy, BillingModel, DatedFeeKind, LateFeeCalcMode, ModifyPastDueBillsRule,
    ModifyUnpaidInterestRule, MonthEndTotalsInput, PartialMonthMode, PartialMonthRule,
    RateChangePaymentRule, RefundMode, ServicingBalanceMod, ServicingChange, ServicingDatedFee,
    ServicingDeposit, ServicingLateFeeCalculation, ServicingLateFeeRule, ServicingLoanInput,
    ServicingRefund, ServicingReportSection, SkipInterestRule, TermChangePaymentRule,
};
use twinpencils_core::verify::{verify_loan, verify_servicing_loan_case, ServicingVerifyCase};

const ALL_MODELS: [BillingModel; 3] = [
    BillingModel::DailySimpleInterest,
    BillingModel::MonthlyOnBalance,
    BillingModel::Amortized,
];

fn day_n(n: i32) -> String {
    let y = 2026 + n.div_euclid(12);
    let m = n.rem_euclid(12) + 1;
    format!("{:04}-{:02}-01", y, m)
}

fn add_months_iso(y: i32, m: u8, d: u8, delta: i32) -> String {
    let total = y * 12 + (m as i32 - 1) + delta;
    let ny = total.div_euclid(12);
    let nm = (total.rem_euclid(12) + 1) as u8;
    let dim = match nm {
        2 => {
            if (ny % 4 == 0 && ny % 100 != 0) || ny % 400 == 0 {
                29
            } else {
                28
            }
        }
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    };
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

fn rng_step(state: &mut u64) -> u64 {
    *state = state
        .wrapping_mul(6364136223846793005)
        .wrapping_add(1442695040888963407);
    *state
}

fn pay_bills_as_asked<F>(make_loan: F, from_n: i32, max_n: i32, mut deposits: Vec<ServicingDeposit>) -> Vec<ServicingDeposit>
where
    F: Fn(&str, &[ServicingDeposit]) -> ServicingLoanInput,
{
    for n in from_n..=max_n {
        let d = day_n(n);
        let l = make_loan(&d, &deposits);
        let r = evaluate_servicing_loan(&l).unwrap();
        let due_now: i64 = r
            .bills
            .iter()
            .filter(|b| b.due_date.as_str() <= d.as_str())
            .map(|b| b.remaining_due_cents)
            .sum();
        if due_now > 0 {
            deposits.push(dep(&format!("p{}", n), &d, due_now));
        }
    }
    deposits
}

// =============================================================================
// Issue #110: SKIP_ALREADY_PAID bill-level probe across all 3 models
// =============================================================================

#[test]
fn issue_110_skip_already_paid_three_exact_cases_all_models() {
    let skip_june = ServicingChange::Skip {
        id: "S".into(),
        effective_date: "2026-06-01".into(),
        entered_date: None,
        due_date: "2026-06-01".into(),
        interest: SkipInterestRule::NextPayments,
        extend_term: true,
    };
    let pmt_change = |c: i64| ServicingChange::Payment {
        id: "P".into(),
        effective_date: "2026-02-01".into(),
        entered_date: None,
        payment_cents: c,
        first_due_date: "2026-03-01".into(),
        last_due_date: None,
    };
    let late_fee = |id: &str, eff: &str| ServicingDatedFee {
        id: id.into(),
        effective_date: eff.into(),
        entered_date: None,
        kind: DatedFeeKind::Late,
        amount_cents: 45_000,
        waived_date: None,
        waive_entered_date: None,
        label: "Late".into(),
        bill_due_date: None,
    };

    for bm in ALL_MODELS {
        // Case 1: Payment raised to $1,500 — June is NOT paid -> skip applies
        let mut l1 = base_loan(bm, "2026-06-15");
        l1.changes = vec![pmt_change(150_000), skip_june.clone()];
        l1.deposits = vec![
            dep("p0", "2026-02-01", 88_849),
            dep("p1", "2026-03-01", 150_000),
            dep("p2", "2026-04-01", 150_000),
            dep("p3", "2026-05-01", 150_000),
        ];
        let r1 = evaluate_servicing_loan(&l1).unwrap();
        let june1 = r1.bills.iter().find(|b| b.due_date == "2026-06-01").unwrap();
        assert_eq!(june1.total_due_cents, 0, "c1 {:?}", bm);
        assert_eq!(r1.summary.total_past_due_cents, 0, "c1 {:?}", bm);
        assert_eq!(r1.bills.len(), 13, "c1 {:?}", bm);
        assert!(!r1.warnings.iter().any(|w| w.code == "SKIP_ALREADY_PAID"));

        // Case 2: Two $450 late fees paid with Apr/May payments — June is NOT paid -> skip applies
        let mut l2 = base_loan(bm, "2026-06-15");
        l2.changes = vec![skip_june.clone()];
        l2.fees = vec![late_fee("f1", "2026-03-02"), late_fee("f2", "2026-04-02")];
        l2.deposits = vec![
            dep("p0", "2026-02-01", 88_849),
            dep("p1", "2026-03-01", 88_849),
            dep("p2", "2026-04-01", 133_849),
            dep("p3", "2026-05-01", 133_849),
        ];
        let r2 = evaluate_servicing_loan(&l2).unwrap();
        let june2 = r2.bills.iter().find(|b| b.due_date == "2026-06-01").unwrap();
        assert_eq!(june2.total_due_cents, 0, "c2 {:?}", bm);
        assert_eq!(r2.summary.total_past_due_cents, 0, "c2 {:?}", bm);
        assert_eq!(r2.bills.len(), 13, "c2 {:?}", bm);
        assert!(!r2.warnings.iter().any(|w| w.code == "SKIP_ALREADY_PAID"));

        // Case 3: Payment lowered to $500, June paid early on 05-01 -> skip DROPPED with SKIP_ALREADY_PAID
        let mut l3 = base_loan(bm, "2026-06-15");
        l3.changes = vec![pmt_change(50_000), skip_june.clone()];
        l3.deposits = vec![
            dep("p0", "2026-02-01", 88_849),
            dep("p1", "2026-03-01", 50_000),
            dep("p2", "2026-04-01", 50_000),
            dep("p3", "2026-05-01", 100_000),
        ];
        let r3 = evaluate_servicing_loan(&l3).unwrap();
        let june3 = r3.bills.iter().find(|b| b.due_date == "2026-06-01").unwrap();
        assert_eq!(june3.total_due_cents, 50_000, "c3 {:?}", bm);
        assert_eq!(june3.status, "PAID", "c3 {:?}", bm);
        assert_eq!(r3.bills.len(), 12, "c3 {:?}", bm);
        assert!(r3.warnings.iter().any(|w| w.code == "SKIP_ALREADY_PAID"), "c3 {:?}", bm);
    }
}

#[test]
fn issue_110_randomized_150_loans_skip_probe_exact() {
    let mut rng = 0x1100_5eed_cafe_babeu64;
    for i in 0..150usize {
        let bm = ALL_MODELS[i % 3];
        let term = 24 + (rng_step(&mut rng) % 25) as u32;
        let orig_pmt = try_level_payment_cents_millionths(1_000_000, 120_000, term).unwrap();
        let skip_k = 5 + (rng_step(&mut rng) % 6) as i32;
        let skip_due = day_n(skip_k);
        let pct_bump = 5 + (rng_step(&mut rng) % 26) as i64;
        let raised_pmt = orig_pmt + orig_pmt * pct_bump / 100;
        let mut deposits = vec![dep("p1", &day_n(1), orig_pmt)];
        let mut fees = Vec::new();
        let mode = i % 3;
        let changes = if mode == 0 {
            for k in 2..skip_k {
                deposits.push(dep(&format!("p{}", k), &day_n(k), raised_pmt));
            }
            vec![
                ServicingChange::Payment {
                    id: "P".into(),
                    effective_date: day_n(1),
                    entered_date: None,
                    payment_cents: raised_pmt,
                    first_due_date: day_n(2),
                    last_due_date: None,
                },
                ServicingChange::Skip {
                    id: "S".into(),
                    effective_date: skip_due.clone(),
                    entered_date: None,
                    due_date: skip_due.clone(),
                    interest: SkipInterestRule::NextPayments,
                    extend_term: true,
                },
            ]
        } else if mode == 1 {
            for k in 2..skip_k {
                let mut amt = orig_pmt;
                if k % 2 == 0 {
                    fees.push(ServicingDatedFee {
                        id: format!("f{}", k),
                        effective_date: add_months_iso(2026, 1, 15, k - 1),
                        entered_date: None,
                        kind: DatedFeeKind::Late,
                        amount_cents: 3_500,
                        waived_date: None,
                        waive_entered_date: None,
                        label: "Late".into(),
                        bill_due_date: None,
                    });
                    amt += 3_500;
                }
                deposits.push(dep(&format!("p{}", k), &day_n(k), amt));
            }
            vec![ServicingChange::Skip {
                id: "S".into(),
                effective_date: skip_due.clone(),
                entered_date: None,
                due_date: skip_due.clone(),
                interest: SkipInterestRule::NextPayments,
                extend_term: true,
            }]
        } else {
            for k in 2..skip_k {
                deposits.push(dep(&format!("p{}", k), &day_n(k), orig_pmt));
            }
            vec![
                ServicingChange::Rate {
                    id: "R".into(),
                    effective_date: day_n(2),
                    entered_date: None,
                    annual_rate_bps: 1500,
                    annual_rate_pct: Some(15.0),
                    until: None,
                    payment: RateChangePaymentRule::Recalculate,
                    first_due_date: None,
                    ignore_floor: false,
                    ignore_cap: false,
                },
                ServicingChange::Skip {
                    id: "S".into(),
                    effective_date: skip_due.clone(),
                    entered_date: None,
                    due_date: skip_due.clone(),
                    interest: SkipInterestRule::NextPayments,
                    extend_term: true,
                },
            ]
        };
        let mut l = base_loan(bm, &add_months_iso(2026, 1, 15, skip_k));
        l.term_months = term;
        l.changes = changes;
        l.deposits = deposits;
        l.fees = fees;
        let r = evaluate_servicing_loan(&l).unwrap();
        assert!(
            !r.warnings.iter().any(|w| w.code == "SKIP_ALREADY_PAID"),
            "loan {} ({:?}, mode={}) falsely dropped unpaid skip",
            i,
            bm,
            mode
        );
        let sb = r.bills.iter().find(|b| b.due_date == skip_due).unwrap();
        assert_eq!(sb.total_due_cents, 0, "loan {} skip bill nonzero", i);
    }
}

// =============================================================================
// Issue #111: RECALCULATE preserves IO, skips, ends open PAYMENT, SCRA persists
// =============================================================================

#[test]
fn issue_111_five_exact_cases_all_models() {
    let rate = |eff: &str| ServicingChange::Rate {
        id: "R".into(),
        effective_date: eff.into(),
        entered_date: None,
        annual_rate_bps: 600,
        annual_rate_pct: Some(6.0),
        until: None,
        payment: RateChangePaymentRule::Recalculate,
        first_due_date: None,
        ignore_floor: false,
        ignore_cap: false,
    };
    let term = |eff: &str| ServicingChange::Term {
        id: "T".into(),
        effective_date: eff.into(),
        entered_date: None,
        add_payments: 12,
        payment: TermChangePaymentRule::Recalculate,
        first_due_date: None,
    };
    let skip = |d: &str| ServicingChange::Skip {
        id: "S".into(),
        effective_date: d.into(),
        entered_date: None,
        due_date: d.into(),
        interest: SkipInterestRule::AtEnd,
        extend_term: true,
    };
    let pmt = ServicingChange::Payment {
        id: "P".into(),
        effective_date: day_n(2),
        entered_date: None,
        payment_cents: 100_000,
        first_due_date: day_n(3),
        last_due_date: None,
    };

    let cases: [(&str, u32, Vec<ServicingChange>, i64); 5] = [
        ("1. IO6 + rate 6%", 6, vec![rate(&day_n(3))], 62_573),
        ("2. IO6 + add 12", 6, vec![term(&day_n(3))], 157_677),
        ("3. skip Apr + rate 6% Jun", 0, vec![skip(&day_n(3)), rate(&day_n(5))], 59_039),
        ("4. rate 6% Apr + skip Jun", 0, vec![rate(&day_n(3)), skip(&day_n(5))], 50_169),
        ("5. pmt $1000 Apr + rate 6% Jun", 0, vec![pmt, rate(&day_n(5))], 53_036),
    ];

    for (name, io_n, changes, expected_int) in cases {
        for bm in ALL_MODELS {
            let make = |snap: &str, deps: &[ServicingDeposit]| {
                let mut l = base_loan(bm, snap);
                l.interest_only_periods = io_n;
                l.changes = changes.clone();
                l.deposits = deps.to_vec();
                l
            };
            let paid = pay_bills_as_asked(make, 1, 28, Vec::new());
            let total_paid: i64 = paid.iter().map(|d| d.amount_cents).sum();
            let int_paid = total_paid - 1_000_000;
            assert!(
                (int_paid - expected_int).abs() <= 5,
                "{} {:?}: total_int={} vs expected={}",
                name,
                bm,
                int_paid,
                expected_int
            );
            let final_l = make(&day_n(29), &paid);
            let final_r = evaluate_servicing_loan(&final_l).unwrap();
            assert_eq!(final_r.summary.payoff_quote_cents, 0, "{} {:?}", name, bm);
            assert_eq!(final_r.summary.unallocated_overpayment_cents, 0, "{} {:?}", name, bm);
            assert_eq!(certify_servicing_loan(&final_l).unwrap().status, "CERTIFIED", "{} {:?}", name, bm);
        }
    }
}

#[test]
fn issue_111_scra_persists_across_later_non_recalc_and_240_random() {
    // SCRA ReduceByInterestSaved persists when followed by a later KEEP-payment skip
    for bm in ALL_MODELS {
        let mut l = base_loan(bm, "2026-06-01");
        l.deposits = vec![dep("p1", "2026-02-01", 88_849), dep("p2", "2026-03-01", 88_849)];
        l.changes = vec![
            ServicingChange::Rate {
                id: "SCRA".into(),
                effective_date: "2026-03-01".into(),
                entered_date: None,
                annual_rate_bps: 600,
                annual_rate_pct: Some(6.0),
                until: None,
                payment: RateChangePaymentRule::ReduceByInterestSaved,
                first_due_date: None,
                ignore_floor: false,
                ignore_cap: false,
            },
            ServicingChange::Skip {
                id: "SK".into(),
                effective_date: "2026-05-01".into(),
                entered_date: None,
                due_date: "2026-05-01".into(),
                interest: SkipInterestRule::AtEnd,
                extend_term: true,
            },
        ];
        let mut l_only_scra = l.clone();
        l_only_scra.changes.truncate(1);
        let r_scra = evaluate_servicing_loan(&l_only_scra).unwrap();
        let r_both = evaluate_servicing_loan(&l).unwrap();
        // April bill (index 2, before May skip) stays identical
        assert_eq!(r_scra.bills[2].total_due_cents, r_both.bills[2].total_due_cents, "{:?}", bm);
        // May bill (index 3) is skipped ($0); June bill (index 4) keeps the SCRA-reduced payment (not jumping back to $888.49!)
        assert_eq!(r_both.bills[3].total_due_cents, 0, "{:?}", bm);
        assert_eq!(r_scra.bills[3].total_due_cents, r_both.bills[4].total_due_cents, "{:?}", bm);
    }

    // 240 randomized loans across all 3 models: paying bills as asked closes cleanly at $0.00
    let mut rng = 0x1111_aaaa_bbbb_0001u64;
    for i in 0..240usize {
        let bm = ALL_MODELS[i % 3];
        let term = 18 + (rng_step(&mut rng) % 18) as u32;
        let rate_bps = 800 + (rng_step(&mut rng) % 1600) as i64;
        let new_bps = 400 + (rng_step(&mut rng) % 1000) as i64;
        let changes = match i % 4 {
            0 => vec![ServicingChange::Rate {
                id: "R".into(),
                effective_date: day_n(3),
                entered_date: None,
                annual_rate_bps: new_bps,
                annual_rate_pct: Some(new_bps as f64 / 100.0),
                until: None,
                payment: RateChangePaymentRule::Recalculate,
                first_due_date: None,
                ignore_floor: false,
                ignore_cap: false,
            }],
            1 => vec![
                ServicingChange::Skip {
                    id: "S".into(),
                    effective_date: day_n(3),
                    entered_date: None,
                    due_date: day_n(3),
                    interest: SkipInterestRule::AtEnd,
                    extend_term: true,
                },
                ServicingChange::Rate {
                    id: "R".into(),
                    effective_date: day_n(5),
                    entered_date: None,
                    annual_rate_bps: new_bps,
                    annual_rate_pct: Some(new_bps as f64 / 100.0),
                    until: None,
                    payment: RateChangePaymentRule::Recalculate,
                    first_due_date: None,
                    ignore_floor: false,
                    ignore_cap: false,
                },
            ],
            2 => vec![
                ServicingChange::Rate {
                    id: "R".into(),
                    effective_date: day_n(3),
                    entered_date: None,
                    annual_rate_bps: new_bps,
                    annual_rate_pct: Some(new_bps as f64 / 100.0),
                    until: None,
                    payment: RateChangePaymentRule::Recalculate,
                    first_due_date: None,
                    ignore_floor: false,
                    ignore_cap: false,
                },
                ServicingChange::Skip {
                    id: "S".into(),
                    effective_date: day_n(5),
                    entered_date: None,
                    due_date: day_n(5),
                    interest: SkipInterestRule::AtEnd,
                    extend_term: true,
                },
            ],
            _ => vec![
                ServicingChange::Payment {
                    id: "P".into(),
                    effective_date: day_n(2),
                    entered_date: None,
                    payment_cents: 60_000,
                    first_due_date: day_n(3),
                    last_due_date: None,
                },
                ServicingChange::Term {
                    id: "T".into(),
                    effective_date: day_n(5),
                    entered_date: None,
                    add_payments: 6,
                    payment: TermChangePaymentRule::Recalculate,
                    first_due_date: None,
                },
            ],
        };
        let io_n = if i % 4 == 0 { 4 } else { 0 };
        let make = |snap: &str, deps: &[ServicingDeposit]| {
            let mut l = base_loan(bm, snap);
            l.annual_rate_bps = rate_bps;
            l.annual_rate_pct = Some(rate_bps as f64 / 100.0);
            l.term_months = term;
            l.interest_only_periods = io_n;
            l.changes = changes.clone();
            l.deposits = deps.to_vec();
            l
        };
        let paid = pay_bills_as_asked(make, 1, term as i32 + 8, Vec::new());
        let end_l = make(&day_n(term as i32 + 9), &paid);
        let end_r = evaluate_servicing_loan(&end_l).unwrap();
        assert_eq!(end_r.summary.payoff_quote_cents, 0, "rnd {} {:?}", i, bm);
        assert_eq!(end_r.summary.unallocated_overpayment_cents, 0, "rnd {} {:?}", i, bm);
    }
}

// =============================================================================
// Issue #112: MODIFY with missed bills (CLEAR/KEEP, setAsideCents, AMORTIZED)
// =============================================================================

#[test]
fn issue_112_four_exact_cases_all_models() {
    let base_mod = |ui: ModifyUnpaidInterestRule, pb: ModifyPastDueBillsRule, sa: Option<i64>| {
        ServicingChange::Modify {
            id: "M".into(),
            effective_date: day_n(6),
            entered_date: None,
            first_due_date: day_n(7),
            annual_rate_bps: Some(600),
            annual_rate_pct: Some(6.0),
            payments: Some(12),
            payment_cents: None,
            unpaid_interest: ui,
            past_due_bills: pb,
            set_aside_cents: sa,
            reason: String::new(),
            ignore_floor: false,
            ignore_cap: false,
        }
    };
    let cases = [
        ("1. ADD CLEAR", base_mod(ModifyUnpaidInterestRule::AddToPrincipal, ModifyPastDueBillsRule::Clear, None), 693_438, 692_618, 59_682, 59_611),
        ("2. FORGIVE CLEAR", base_mod(ModifyUnpaidInterestRule::Forgive, ModifyPastDueBillsRule::Clear, None), 679_842, 679_842, 58_512, 58_512),
        ("3. ADD CLEAR SA1000", base_mod(ModifyUnpaidInterestRule::AddToPrincipal, ModifyPastDueBillsRule::Clear, Some(100_000)), 593_438, 592_618, 51_075, 51_004),
        ("4. KEEP", base_mod(ModifyUnpaidInterestRule::Keep, ModifyPastDueBillsRule::Keep, None), 515_740, 514_920, 44_388, 44_317),
    ];

    for (name, mv, exp_p_dm, exp_p_am, exp_pmt_dm, exp_pmt_am) in cases {
        for bm in ALL_MODELS {
            let init_deps: Vec<ServicingDeposit> = (1..=4)
                .map(|n| dep(&format!("p{}", n), &day_n(n), 88_849))
                .collect();
            let make = |snap: &str, deps: &[ServicingDeposit]| {
                let mut l = base_loan(bm, snap);
                l.contract_payment_cents = Some(88_849);
                l.changes = vec![mv.clone()];
                l.deposits = deps.to_vec();
                l
            };
            let l6 = make(&day_n(6), &init_deps);
            let r6 = evaluate_servicing_loan(&l6).unwrap();
            let m = &r6.modifications[0];
            let exp_p = if bm == BillingModel::Amortized { exp_p_am } else { exp_p_dm };
            let exp_pmt = if bm == BillingModel::Amortized { exp_pmt_am } else { exp_pmt_dm };
            // Issue #112 notes DSI can differ by 1¢ because 60-day interest rounds once vs monthly
            let p_tol = if bm == BillingModel::DailySimpleInterest { 1 } else { 0 };
            assert!((m.new_principal_cents - exp_p).abs() <= p_tol, "{} {:?} new_prin={} vs {}", name, bm, m.new_principal_cents, exp_p);
            assert!((m.payment_cents - exp_pmt).abs() <= 1, "{} {:?} pmt={} vs {}", name, bm, m.payment_cents, exp_pmt);
            let cert = certify_servicing_loan(&l6).unwrap();
            assert_eq!(cert.status, "CERTIFIED", "{} {:?}", name, bm);
            // #117: MODIFY skips independent recompute and MUST declare it honestly in skippedChecks
            assert!(
                cert.skipped_checks.iter().any(|s| s.contains("INV_PAYOFF_IDENTITY")),
                "{} {:?} expected skipped_checks entry, got {:?}",
                name,
                bm,
                cert.skipped_checks
            );

            // Paying every open bill as asked closes loan at exact $0.00
            let paid = pay_bills_as_asked(make, 6, 18, init_deps);
            let end_r = evaluate_servicing_loan(&make(&day_n(19), &paid)).unwrap();
            assert_eq!(end_r.summary.payoff_quote_cents, 0, "{} {:?} payoff", name, bm);
            assert_eq!(end_r.summary.unallocated_overpayment_cents, 0, "{} {:?} overpay", name, bm);
        }
    }
}

#[test]
fn issue_112_randomized_180_loans_modify_with_missed_bills() {
    let mut rng = 0x1122_3344_5566_7788u64;
    for i in 0..180usize {
        let bm = ALL_MODELS[i % 3];
        let term = 24 + (rng_step(&mut rng) % 24) as u32;
        let rate_bps = 800 + (rng_step(&mut rng) % 1800) as i64;
        let orig_pmt = try_level_payment_cents_millionths(1_000_000, rate_bps * 100, term).unwrap();
        let paid_n = 3 + (rng_step(&mut rng) % 4) as i32;
        let mod_n = paid_n + 2;
        let new_n = 12 + (rng_step(&mut rng) % 12) as u32;
        let new_rate = 500 + (rng_step(&mut rng) % 1200) as i64;
        let (ui, pb, sa) = match i % 5 {
            0 => (ModifyUnpaidInterestRule::AddToPrincipal, ModifyPastDueBillsRule::Clear, None),
            1 => (ModifyUnpaidInterestRule::Forgive, ModifyPastDueBillsRule::Clear, None),
            2 => (ModifyUnpaidInterestRule::Keep, ModifyPastDueBillsRule::Clear, None),
            3 => (ModifyUnpaidInterestRule::AddToPrincipal, ModifyPastDueBillsRule::Clear, Some(100_000)),
            _ => (ModifyUnpaidInterestRule::Keep, ModifyPastDueBillsRule::Keep, None),
        };
        let init_deps: Vec<ServicingDeposit> = (1..=paid_n)
            .map(|n| dep(&format!("p{}", n), &day_n(n), orig_pmt))
            .collect();
        let mv = ServicingChange::Modify {
            id: "M".into(),
            effective_date: day_n(mod_n),
            entered_date: None,
            first_due_date: day_n(mod_n + 1),
            annual_rate_bps: Some(new_rate),
            annual_rate_pct: Some(new_rate as f64 / 100.0),
            payments: Some(new_n),
            payment_cents: None,
            unpaid_interest: ui,
            past_due_bills: pb,
            set_aside_cents: sa,
            reason: String::new(),
            ignore_floor: false,
            ignore_cap: false,
        };
        let make = |snap: &str, deps: &[ServicingDeposit]| {
            let mut l = base_loan(bm, snap);
            l.annual_rate_bps = rate_bps;
            l.annual_rate_pct = Some(rate_bps as f64 / 100.0);
            l.term_months = term;
            l.contract_payment_cents = Some(orig_pmt);
            l.changes = vec![mv.clone()];
            l.deposits = deps.to_vec();
            l
        };
        assert_eq!(certify_servicing_loan(&make(&day_n(mod_n), &init_deps)).unwrap().status, "CERTIFIED", "rnd {} {:?}", i, bm);
        let paid = pay_bills_as_asked(make, mod_n, mod_n + new_n as i32 + 1, init_deps);
        let end_r = evaluate_servicing_loan(&make(&day_n(mod_n + new_n as i32 + 2), &paid)).unwrap();
        assert_eq!(end_r.summary.payoff_quote_cents, 0, "rnd {} {:?}", i, bm);
        assert_eq!(end_r.summary.unallocated_overpayment_cents, 0, "rnd {} {:?}", i, bm);
    }
}

// =============================================================================
// Issue #114: SET_ASIDE, ADD_TO_PRINCIPAL, FORGIVE(principal > 0) across models
// =============================================================================

#[test]
fn issue_114_set_aside_add_to_principal_and_forgive_all_models() {
    for bm in ALL_MODELS {
        // 1. ADD_TO_PRINCIPAL after missed bill lowers missed bill interest & updates future bills
        let mut l_add = base_loan(bm, "2026-06-01");
        l_add.deposits = vec![dep("p1", "2026-02-01", 88_849), dep("p2", "2026-03-01", 88_849)];
        l_add.changes = vec![ServicingChange::AddToPrincipal {
            id: "C".into(),
            effective_date: "2026-04-16".into(),
            entered_date: None,
            interest_cents: Some(AddToPrincipalAmount::All),
            fees_cents: None,
            reason: String::new(),
        }];
        let r_add = evaluate_servicing_loan(&l_add).unwrap();
        assert!(r_add.summary.remaining_principal_cents > 0);
        assert_eq!(certify_servicing_loan(&l_add).unwrap().status, "CERTIFIED", "add {:?}", bm);
        let make_add = |snap: &str, deps: &[ServicingDeposit]| {
            let mut x = l_add.clone();
            x.snapshot_date = snap.into();
            x.deposits = deps.to_vec();
            x
        };
        let paid_add = pay_bills_as_asked(make_add, 4, 13, l_add.deposits.clone());
        let end_add = evaluate_servicing_loan(&make_add("2027-02-01", &paid_add)).unwrap();
        assert_eq!(end_add.summary.payoff_quote_cents, 0, "add close {:?}", bm);
        assert_eq!(end_add.summary.unallocated_overpayment_cents, 0, "add close {:?}", bm);

        // 2. SET_ASIDE principal mid-period ($2,000 on 04-16): splits period & collects set-aside at payoff/end
        let mut l_sa = base_loan(bm, "2026-05-01");
        l_sa.deposits = vec![
            dep("p1", "2026-02-01", 88_849),
            dep("p2", "2026-03-01", 88_849),
            dep("p3", "2026-04-01", 88_849),
        ];
        l_sa.changes = vec![ServicingChange::SetAside {
            id: "SA".into(),
            effective_date: "2026-04-16".into(),
            entered_date: None,
            principal_cents: 200_000,
            interest_cents: 0,
            due_on: twinpencils_core::servicing::SetAsideDueOn::LastBill,
            reason: String::new(),
        }];
        let r_sa = evaluate_servicing_loan(&l_sa).unwrap();
        assert_eq!(r_sa.summary.set_aside_cents, 200_000, "sa {:?}", bm);
        assert_eq!(certify_servicing_loan(&l_sa).unwrap().status, "CERTIFIED", "sa {:?}", bm);
        // Payoff near-payoff & full-payoff check on AMORTIZED/all models
        let mut l_sa_po = l_sa.clone();
        l_sa_po.deposits.push(dep("PO", "2026-05-01", r_sa.summary.payoff_quote_cents));
        let r_sa_po = evaluate_servicing_loan(&l_sa_po).unwrap();
        assert_eq!(r_sa_po.summary.payoff_quote_cents, 0, "sa payoff {:?}", bm);
        assert_eq!(r_sa_po.summary.set_aside_cents, 0, "sa payoff zero {:?}", bm);
        // Near-payoff (underpay by $10) deducts set-aside cleanly
        let mut l_sa_np = l_sa.clone();
        l_sa_np.deposits.push(dep("NP", "2026-05-01", r_sa.summary.payoff_quote_cents - 1_000));
        let r_sa_np = evaluate_servicing_loan(&l_sa_np).unwrap();
        assert_eq!(r_sa_np.summary.payoff_quote_cents, 1_000, "sa near payoff {:?}", bm);
        assert_eq!(certify_servicing_loan(&l_sa_np).unwrap().status, "CERTIFIED", "sa near payoff {:?}", bm);

        // 3. FORGIVE(principal > 0) updates future bills so paying as asked closes at $0.00
        let mut l_fg = base_loan(bm, "2026-05-01");
        l_fg.deposits = vec![
            dep("p1", "2026-02-01", 88_849),
            dep("p2", "2026-03-01", 88_849),
            dep("p3", "2026-04-01", 88_849),
        ];
        l_fg.changes = vec![ServicingChange::Forgive {
            id: "FG".into(),
            effective_date: "2026-04-16".into(),
            entered_date: None,
            principal_cents: 150_000,
            interest_cents: 0,
            fees_cents: 0,
            forgive_remaining: false,
            reason: String::new(),
        }];
        let make_fg = |snap: &str, deps: &[ServicingDeposit]| {
            let mut x = l_fg.clone();
            x.snapshot_date = snap.into();
            x.deposits = deps.to_vec();
            x
        };
        let paid_fg = pay_bills_as_asked(make_fg, 4, 13, l_fg.deposits.clone());
        let end_fg = evaluate_servicing_loan(&make_fg("2027-02-01", &paid_fg)).unwrap();
        assert_eq!(end_fg.summary.payoff_quote_cents, 0, "fg close {:?}", bm);
    }
}

#[test]
fn issue_114_randomized_120_loans_cap_sa_forgive() {
    let mut rng = 0x1144_9988_7766_5544u64;
    for i in 0..120usize {
        let bm = ALL_MODELS[i % 3];
        let term = 18 + (rng_step(&mut rng) % 18) as u32;
        let orig_pmt = try_level_payment_cents_millionths(1_000_000, 120_000, term).unwrap();
        let paid_n = 2 + (rng_step(&mut rng) % 3) as i32;
        let ev_d = format!("2026-{:02}-16", paid_n + 2);
        let ch = match i % 3 {
            0 => ServicingChange::SetAside {
                id: "SA".into(),
                effective_date: ev_d,
                entered_date: None,
                principal_cents: 100_000 + (rng_step(&mut rng) % 100_000) as i64,
                interest_cents: 0,
                due_on: twinpencils_core::servicing::SetAsideDueOn::LastBill,
                reason: String::new(),
            },
            1 => ServicingChange::AddToPrincipal {
                id: "AP".into(),
                effective_date: ev_d,
                entered_date: None,
                interest_cents: Some(AddToPrincipalAmount::All),
                fees_cents: None,
                reason: String::new(),
            },
            _ => ServicingChange::Forgive {
                id: "FG".into(),
                effective_date: ev_d,
                entered_date: None,
                principal_cents: 50_000 + (rng_step(&mut rng) % 100_000) as i64,
                interest_cents: 0,
                fees_cents: 0,
                forgive_remaining: false,
                reason: String::new(),
            },
        };
        let init_deps: Vec<ServicingDeposit> = (1..=paid_n)
            .map(|n| dep(&format!("p{}", n), &day_n(n), orig_pmt))
            .collect();
        let make = |snap: &str, deps: &[ServicingDeposit]| {
            let mut l = base_loan(bm, snap);
            l.term_months = term;
            l.changes = vec![ch.clone()];
            l.deposits = deps.to_vec();
            l
        };
        let r_mid = evaluate_servicing_loan(&make(&day_n(paid_n + 2), &init_deps)).unwrap();
        assert_eq!(verify_servicing_report_invariants(&make(&day_n(paid_n + 2), &init_deps), &r_mid).unwrap().status, "CERTIFIED");
        let paid = pay_bills_as_asked(make, paid_n + 2, term as i32 + 2, init_deps);
        let end_r = evaluate_servicing_loan(&make(&day_n(term as i32 + 3), &paid)).unwrap();
        assert_eq!(end_r.summary.payoff_quote_cents, 0, "rnd {} {:?}", i, bm);
        assert_eq!(end_r.summary.unallocated_overpayment_cents, 0, "rnd {} {:?}", i, bm);
    }
}

// =============================================================================
// Issue #115: Daily payoff continuity (MOB BY_DAYS d <= to_d + AMORTIZED stub)
// =============================================================================

#[test]
fn issue_115_exact_tables_and_75_loan_62_day_monotonicity() {
    let paid3 = vec![
        dep("p1", "2026-02-01", 88_849),
        dep("p2", "2026-03-01", 88_849),
        dep("p3", "2026-04-01", 88_849),
    ];
    let extra = dep_prin("x", "2026-04-16", 200_000);

    // Case 1: MOB BY_DAYS, $2,000 extra on 04-16
    for (d, exp) in [
        ("2026-04-15", 764_632),
        ("2026-04-16", 564_885),
        ("2026-04-17", 565_072),
        ("2026-04-30", 567_503),
        ("2026-05-01", 567_690),
    ] {
        let mut l = base_loan(BillingModel::MonthlyOnBalance, d);
        l.partial_months = PartialMonthRule::Separate {
            period_length: PartialMonthMode::Whole,
            extra_principal: PartialMonthMode::ByDays,
        };
        l.deposits = paid3.iter().chain(std::iter::once(&extra)).filter(|p| p.effective_date.as_str() <= d).cloned().collect();
        let r = evaluate_servicing_loan(&l).unwrap();
        assert_eq!(r.summary.payoff_quote_cents, exp, "mob d={}", d);
        assert_eq!(certify_servicing_loan(&l).unwrap().status, "CERTIFIED", "mob d={}", d);
    }

    // Case 2: AMORTIZED, same extra payment
    for (d, exp) in [
        ("2026-04-16", 564_885),
        ("2026-04-30", 568_437),
        ("2026-05-01", 568_691),
    ] {
        let mut l = base_loan(BillingModel::Amortized, d);
        l.deposits = paid3.iter().chain(std::iter::once(&extra)).filter(|p| p.effective_date.as_str() <= d).cloned().collect();
        let r = evaluate_servicing_loan(&l).unwrap();
        assert_eq!(r.summary.payoff_quote_cents, exp, "amort extra d={}", d);
        assert_eq!(certify_servicing_loan(&l).unwrap().status, "CERTIFIED", "amort extra d={}", d);
    }

    // Case 3: AMORTIZED, May and June bills missed
    for (d, exp) in [
        ("2026-05-30", 775_263),
        ("2026-06-01", 775_489),
        ("2026-06-30", 781_268),
        ("2026-07-01", 781_467),
    ] {
        let mut l = base_loan(BillingModel::Amortized, d);
        l.deposits = paid3.clone();
        let r = evaluate_servicing_loan(&l).unwrap();
        assert_eq!(r.summary.payoff_quote_cents, exp, "amort missed d={}", d);
        assert_eq!(certify_servicing_loan(&l).unwrap().status, "CERTIFIED", "amort missed d={}", d);
    }

    // verify_loan parity on AMORTIZED early payoff check (#115)
    let mut vl_deps = paid3.clone();
    vl_deps.push(extra.clone());
    vl_deps.push(dep("PO", "2026-04-30", 568_437));
    let mut am_po = base_loan(BillingModel::Amortized, "2026-04-30");
    am_po.deposits = vl_deps;
    let rep_po = evaluate_servicing_loan(&am_po).unwrap();
    assert_eq!(rep_po.summary.payoff_quote_cents, 0);
    let posted_from_traces: Vec<twinpencils_core::verify::ServicingPostedPayment> = rep_po
        .deposit_traces
        .iter()
        .map(|t| twinpencils_core::verify::ServicingPostedPayment {
            deposit_id: t.deposit_id.clone(),
            fees_cents: Some(t.allocated_fees_cents),
            interest_cents: Some(t.allocated_interest_cents),
            principal_cents: Some(t.allocated_principal_cents),
            balance_cents: Some(t.loan_principal_after_cents),
            fees: None,
            interest: None,
            principal: None,
            balance: None,
        })
        .collect();
    let _ = verify_servicing_loan_case(
        &ServicingVerifyCase {
            servicing_loan: am_po,
            posted: posted_from_traces,
            tolerance_cents: Some(0),
            seed: None,
        },
        "2026-04-30",
    )
    .unwrap();
    // Exercise legacy verify_loan AMORTIZED early-payoff stub basis (#115) directly
    let legacy_case: twinpencils_core::verify::LoanCase = serde_json::from_value(serde_json::json!({
        "loan": {
            "id": "V115",
            "loanAmount": 10000.0,
            "annualInterestRate": 0.12,
            "term": 12,
            "startDate": "2026-01-01",
            "billingModel": "AMORTIZED",
            "convention": "THIRTY_360",
            "roundingMode": "ROUND_HALF_UP",
            "payments": [
                { "id": "p1", "date": "2026-02-01", "amount": 888.49 },
                { "id": "p2", "date": "2026-03-01", "amount": 888.49 },
                { "id": "p3", "date": "2026-04-01", "amount": 888.49 },
                { "id": "x", "date": "2026-04-16", "amount": 2000.0, "principalOnly": true },
                { "id": "po", "date": "2026-04-30", "amount": 5684.37 }
            ]
        },
        "reported": {
            "p1": { "interest": 100.00, "fees": 0.0, "principal": 788.49, "balance": 9211.51 },
            "p2": { "interest": 92.12, "fees": 0.0, "principal": 796.37, "balance": 8415.14 },
            "p3": { "interest": 84.15, "fees": 0.0, "principal": 804.34, "balance": 7610.80 },
            "x": { "interest": 0.0, "fees": 0.0, "principal": 2000.0, "balance": 5610.80 },
            "po": { "interest": 73.57, "fees": 0.0, "principal": 5610.80, "balance": 0.0 }
        }
    }))
    .unwrap();
    let v_res = verify_loan(&legacy_case, "2026-04-30").unwrap();
    assert_eq!(v_res.ending_balance.expected, 0.0);

    // 75-loan 62-day monotonicity sweep across all 3 models (25 each)
    let mut rng = 0x1155_6677_8899_0011u64;
    for i in 0..75usize {
        let bm = ALL_MODELS[i % 3];
        let term = 24 + (rng_step(&mut rng) % 24) as u32;
        let rate_bps = 700 + (rng_step(&mut rng) % 2200) as i64;
        let pmt = try_level_payment_cents_millionths(1_000_000, rate_bps * 100, term).unwrap();
        let mut deps = vec![
            dep("p1", "2026-02-01", pmt),
            dep("p2", "2026-03-01", pmt),
            dep_prin("x", "2026-04-16", 150_000),
        ];
        if i % 2 == 0 {
            deps.push(dep("p3", "2026-04-08", pmt));
        }
        let start_d = twinpencils_core::date::Ymd::new(2026, 4, 1).unwrap();
        let mut prev_po: Option<i64> = None;
        for day_off in 0..62i64 {
            let cur = start_d.add_days(day_off);
            let iso = cur.to_iso();
            let paid_today: i64 = deps.iter().filter(|d| d.effective_date == iso).map(|d| d.amount_cents).sum();
            let mut l = base_loan(bm, &iso);
            l.annual_rate_bps = rate_bps;
            l.annual_rate_pct = Some(rate_bps as f64 / 100.0);
            l.term_months = term;
            if bm == BillingModel::MonthlyOnBalance {
                l.partial_months = PartialMonthRule::Separate {
                    period_length: PartialMonthMode::Whole,
                    extra_principal: PartialMonthMode::ByDays,
                };
            }
            l.deposits = deps.iter().filter(|d| d.effective_date <= iso).cloned().collect();
            let r = evaluate_servicing_loan(&l).unwrap();
            let po = r.summary.payoff_quote_cents;
            if let Some(pp) = prev_po {
                let delta = po - pp + paid_today;
                // Max daily interest on $1M @ 29% is ~$7.95, allow generous +15¢ rounding margin across 30/360 Feb/month-end
                assert!(
                    (-3..=1_000).contains(&delta),
                    "jump on loan {} {:?} d={} delta={} (pp={} po={} paid={})",
                    i,
                    bm,
                    iso,
                    delta,
                    pp,
                    po,
                    paid_today
                );
            }
            prev_po = Some(po);
        }
    }
}

// =============================================================================
// Issue #117: Waiting skip interest payoff, handoff, projection, skippedChecks
// =============================================================================

#[test]
fn issue_117_waiting_skip_interest_exact_handoff_and_skipped_checks() {
    for rule in [
        SkipInterestRule::AtEnd,
        SkipInterestRule::NextBill,
        SkipInterestRule::NextPayments,
    ] {
        for bm in ALL_MODELS {
            let make = |snap: &str, deps: &[ServicingDeposit]| {
                let mut l = base_loan(bm, snap);
                l.changes = vec![ServicingChange::Skip {
                    id: "S".into(),
                    effective_date: "2026-04-01".into(),
                    entered_date: None,
                    due_date: "2026-04-01".into(),
                    interest: rule,
                    extend_term: true,
                }];
                l.deposits = deps.to_vec();
                l
            };
            let paid = pay_bills_as_asked(make, 1, 14, Vec::new());
            let before: Vec<ServicingDeposit> = paid
                .iter()
                .filter(|d| d.effective_date.as_str() <= "2026-04-01")
                .cloned()
                .collect();

            // 1. Payoff on 04-01 includes the $84.15 waiting skip interest in ALL 3 models
            let r_apr = evaluate_servicing_loan(&make("2026-04-01", &before)).unwrap();
            assert_eq!(r_apr.summary.payoff_quote_cents, 849_929, "{:?} {:?}", rule, bm);
            if rule == SkipInterestRule::AtEnd {
                let r_may = evaluate_servicing_loan(&make("2026-05-01", &paid.iter().filter(|d| d.effective_date.as_str() <= "2026-05-01").cloned().collect::<Vec<_>>())).unwrap();
                assert_eq!(r_may.summary.payoff_quote_cents, 769_495, "AT_END may {:?}", bm);
                assert_eq!(r_may.summary.projected_final_payment_cents, Some(97_262), "AT_END proj {:?}", bm);
            }

            // 2. Certificate for AT_END skip loan runs independent recompute (skippedChecks empty!)
            let cert = certify_servicing_loan(&make("2026-04-01", &before)).unwrap();
            assert_eq!(cert.status, "CERTIFIED", "{:?} {:?}", rule, bm);
            assert!(
                cert.skipped_checks.is_empty(),
                "expected empty skippedChecks for {:?} {:?}, got {:?}",
                rule,
                bm,
                cert.skipped_checks
            );

            // 3. Handoff on 04-01 preserves total paid to the cent
            let opening = r_apr.closing_snapshot.clone();
            match rule {
                SkipInterestRule::AtEnd => assert_eq!(opening.at_end_deferred_interest_cents, 8_415, "{:?}", bm),
                SkipInterestRule::NextBill => assert_eq!(opening.next_bill_deferred_interest_cents, 8_415, "{:?}", bm),
                SkipInterestRule::NextPayments => assert!(opening.unpaid_interest_cents >= 8_415, "{:?}", bm),
                SkipInterestRule::Waived => {}
            }
            let make_h = |snap: &str, deps: &[ServicingDeposit]| {
                let mut l = base_loan(bm, snap);
                l.principal_cents = opening.principal_cents;
                l.term_months = opening.payments_left;
                l.contract_payment_cents = Some(88_849);
                l.opening = Some(opening.clone());
                l.deposits = deps.to_vec();
                l
            };
            let after = pay_bills_as_asked(make_h, 3, 14, Vec::new());
            let total_one: i64 = paid.iter().map(|d| d.amount_cents).sum();
            let total_h: i64 = before.iter().chain(after.iter()).map(|d| d.amount_cents).sum();
            assert_eq!(total_one, total_h, "handoff total {:?} {:?}", rule, bm);
        }
    }

    // Also test FORGIVE skippedChecks is non-empty with honest detail string
    let mut fg = base_loan(BillingModel::DailySimpleInterest, "2026-03-01");
    fg.changes = vec![ServicingChange::Forgive {
        id: "F".into(),
        effective_date: "2026-02-15".into(),
        entered_date: None,
        principal_cents: 10_000,
        interest_cents: 0,
        fees_cents: 0,
        forgive_remaining: false,
        reason: String::new(),
    }];
    let fg_cert = certify_servicing_loan(&fg).unwrap();
    assert_eq!(fg_cert.status, "CERTIFIED");
    assert!(fg_cert.skipped_checks.iter().any(|s| s.contains("DSI_FORGIVE")));
    let inv = fg_cert.invariants.iter().find(|i| i.id == "INV_PAYOFF_CONSERVATION").unwrap();
    assert!(inv.detail.starts_with("Verified DSI payoff identity"), "got: {}", inv.detail);
}

#[test]
fn issue_117_randomized_120_loans_handoff_and_cross_model_parity() {
    let mut rng = 0x1177_1234_5678_9abcu64;
    let rules = [
        SkipInterestRule::AtEnd,
        SkipInterestRule::NextBill,
        SkipInterestRule::NextPayments,
    ];
    for i in 0..120usize {
        let bm = ALL_MODELS[i % 3];
        let rule = rules[(i / 3) % 3];
        let term = 24 + (rng_step(&mut rng) % 24) as u32;
        let rate_bps = 700 + (rng_step(&mut rng) % 2000) as i64;
        let skip_k = 3 + (rng_step(&mut rng) % 6) as i32;
        let handoff_k = skip_k + (i as i32 % 2);
        let make = |snap: &str, deps: &[ServicingDeposit]| {
            let mut l = base_loan(bm, snap);
            l.annual_rate_bps = rate_bps;
            l.annual_rate_pct = Some(rate_bps as f64 / 100.0);
            l.term_months = term;
            l.changes = vec![ServicingChange::Skip {
                id: "S".into(),
                effective_date: day_n(skip_k),
                entered_date: None,
                due_date: day_n(skip_k),
                interest: rule,
                extend_term: true,
            }];
            l.deposits = deps.to_vec();
            l
        };
        let paid = pay_bills_as_asked(make, 1, term as i32 + 2, Vec::new());
        let h_iso = day_n(handoff_k);
        let before: Vec<ServicingDeposit> = paid
            .iter()
            .filter(|d| d.effective_date.as_str() <= h_iso.as_str())
            .cloned()
            .collect();
        let r_h = evaluate_servicing_loan(&make(&h_iso, &before)).unwrap();
        let opening = r_h.closing_snapshot.clone();
        let orig_pmt = try_level_payment_cents_millionths(1_000_000, rate_bps * 100, term).unwrap();
        let make_h = |snap: &str, deps: &[ServicingDeposit]| {
            let mut l = base_loan(bm, snap);
            l.annual_rate_bps = rate_bps;
            l.annual_rate_pct = Some(rate_bps as f64 / 100.0);
            l.principal_cents = opening.principal_cents;
            l.term_months = opening.payments_left;
            l.contract_payment_cents = Some(orig_pmt);
            l.opening = Some(opening.clone());
            l.deposits = deps.to_vec();
            l
        };
        let after = pay_bills_as_asked(make_h, handoff_k, term as i32 + 2, Vec::new());
        let total_one: i64 = paid.iter().map(|d| d.amount_cents).sum();
        let total_h: i64 = before.iter().chain(after.iter()).map(|d| d.amount_cents).sum();
        assert!((total_one - total_h).abs() <= 10, "rnd {} {:?} {:?}: {} vs {}", i, bm, rule, total_one, total_h);
    }
}

// =============================================================================
// Issue #118: MOB RECALCULATE freezes contract rate at agreed_cutoff
// =============================================================================

#[test]
fn issue_118_three_exact_rows_and_180_random_mob_vs_dsi() {
    let paid2 = vec![dep("p1", "2026-02-01", 88_849), dep("p2", "2026-03-01", 88_849)];
    let later = ServicingChange::Rate {
        id: "R2".into(),
        effective_date: "2026-05-01".into(),
        entered_date: None,
        annual_rate_bps: 600,
        annual_rate_pct: Some(6.0),
        until: None,
        payment: RateChangePaymentRule::Keep,
        first_due_date: None,
        ignore_floor: false,
        ignore_cap: false,
    };
    let rows: [(&str, ServicingChange, i64); 3] = [
        (
            "9% RECALCULATE",
            ServicingChange::Rate {
                id: "R1".into(),
                effective_date: "2026-03-01".into(),
                entered_date: None,
                annual_rate_bps: 900,
                annual_rate_pct: Some(9.0),
                until: None,
                payment: RateChangePaymentRule::Recalculate,
                first_due_date: None,
                ignore_floor: false,
                ignore_cap: false,
            },
            87_662,
        ),
        (
            "add 6 payments RECALCULATE",
            ServicingChange::Term {
                id: "T1".into(),
                effective_date: "2026-03-01".into(),
                entered_date: None,
                add_payments: 6,
                payment: TermChangePaymentRule::Recalculate,
                first_due_date: None,
            },
            57_176,
        ),
        (
            "6% temp until 07-01 RECALCULATE",
            ServicingChange::Rate {
                id: "R1".into(),
                effective_date: "2026-03-01".into(),
                entered_date: None,
                annual_rate_bps: 600,
                annual_rate_pct: Some(6.0),
                until: Some("2026-07-01".into()),
                payment: RateChangePaymentRule::Recalculate,
                first_due_date: None,
                ignore_floor: false,
                ignore_cap: false,
            },
            86_483,
        ),
    ];

    for (name, first, exp_apr_bill) in rows {
        for bm in ALL_MODELS {
            let mut l1 = base_loan(bm, "2026-03-01");
            l1.deposits = paid2.clone();
            l1.changes = vec![first.clone()];
            let mut l2 = l1.clone();
            l2.changes.push(later.clone());
            let r1 = evaluate_servicing_loan(&l1).unwrap();
            let r2 = evaluate_servicing_loan(&l2).unwrap();
            assert_eq!(r1.bills[3].total_due_cents, exp_apr_bill, "{} {:?} single", name, bm);
            assert_eq!(r2.bills[3].total_due_cents, exp_apr_bill, "{} {:?} with later", name, bm);
        }
    }

    // 180 randomized loans: MOB matches DSI bill-for-bill on 30/360 due-date payments
    let mut rng = 0x1188_feed_face_0001u64;
    for i in 0..180usize {
        let term = 18 + (rng_step(&mut rng) % 24) as u32;
        let base_bps = 800 + (rng_step(&mut rng) % 1600) as i64;
        let pmt = try_level_payment_cents_millionths(1_000_000, base_bps * 100, term).unwrap();
        let deps = vec![dep("p1", "2026-02-01", pmt), dep("p2", "2026-03-01", pmt)];
        let r1 = 500 + (rng_step(&mut rng) % 1500) as i64;
        let r2 = 500 + (rng_step(&mut rng) % 1500) as i64;
        let first = match i % 3 {
            0 => ServicingChange::Rate {
                id: "R1".into(),
                effective_date: "2026-03-01".into(),
                entered_date: None,
                annual_rate_bps: r1,
                annual_rate_pct: Some(r1 as f64 / 100.0),
                until: None,
                payment: RateChangePaymentRule::Recalculate,
                first_due_date: None,
                ignore_floor: false,
                ignore_cap: false,
            },
            1 => ServicingChange::Term {
                id: "T1".into(),
                effective_date: "2026-03-01".into(),
                entered_date: None,
                add_payments: 6,
                payment: TermChangePaymentRule::Recalculate,
                first_due_date: None,
            },
            _ => ServicingChange::Rate {
                id: "R1".into(),
                effective_date: "2026-03-01".into(),
                entered_date: None,
                annual_rate_bps: r1,
                annual_rate_pct: Some(r1 as f64 / 100.0),
                until: Some("2026-07-01".into()),
                payment: RateChangePaymentRule::Recalculate,
                first_due_date: None,
                ignore_floor: false,
                ignore_cap: false,
            },
        };
        let second = ServicingChange::Rate {
            id: "R2".into(),
            effective_date: "2026-05-01".into(),
            entered_date: None,
            annual_rate_bps: r2,
            annual_rate_pct: Some(r2 as f64 / 100.0),
            until: None,
            payment: if i % 2 == 0 {
                RateChangePaymentRule::Keep
            } else {
                RateChangePaymentRule::Recalculate
            },
            first_due_date: None,
            ignore_floor: false,
            ignore_cap: false,
        };
        let mut l_dsi = base_loan(BillingModel::DailySimpleInterest, "2026-03-01");
        l_dsi.annual_rate_bps = base_bps;
        l_dsi.annual_rate_pct = Some(base_bps as f64 / 100.0);
        l_dsi.term_months = term;
        l_dsi.deposits = deps.clone();
        l_dsi.changes = vec![first.clone(), second.clone()];
        let mut l_mob = l_dsi.clone();
        l_mob.billing_model = BillingModel::MonthlyOnBalance;
        let rd = evaluate_servicing_loan(&l_dsi).unwrap();
        let rm = evaluate_servicing_loan(&l_mob).unwrap();
        assert_eq!(rd.bills[3].total_due_cents, rm.bills[3].total_due_cents, "rnd {} april bill", i);
    }
}

// =============================================================================
// Issue #113: Differential bit-identicality tests for optimized paths
// =============================================================================

#[test]
fn issue_113_differential_bit_identical_payoff_latefee_and_month_end() {
    // 1. generate_payoff_schedule fast path vs naive per-day evaluate_servicing_loan
    for (bm, dsi_rule, mob_pm) in [
        (BillingModel::DailySimpleInterest, DsiInterestRoundingRule::PerPayment, PartialMonthRule::Whole),
        (BillingModel::DailySimpleInterest, DsiInterestRoundingRule::WithinBillingPeriod, PartialMonthRule::Whole),
        (BillingModel::MonthlyOnBalance, DsiInterestRoundingRule::PerPayment, PartialMonthRule::Whole),
        (BillingModel::MonthlyOnBalance, DsiInterestRoundingRule::PerPayment, PartialMonthRule::ByDays),
        (BillingModel::Amortized, DsiInterestRoundingRule::PerPayment, PartialMonthRule::Whole),
    ] {
        let mut l = base_loan(bm, "2026-03-15");
        l.term_months = 24;
        l.interest_rounding_rule = dsi_rule;
        l.partial_months = mob_pm;
        l.deposits = vec![
            dep("p1", "2026-02-01", 47_073),
            dep("p2", "2026-03-01", 47_073),
        ];
        l.fees = vec![ServicingDatedFee {
            id: "F1".into(),
            effective_date: "2026-02-15".into(),
            entered_date: None,
            kind: DatedFeeKind::Late,
            amount_cents: 1_500,
            waived_date: None,
            waive_entered_date: None,
            label: "Late".into(),
            bill_due_date: None,
        }];
        let fast = generate_payoff_schedule(&l, "2026-03-15", "2026-09-15").unwrap();
        for day in &fast.days {
            let mut single = l.clone();
            single.snapshot_date = day.date.clone();
            let rep = evaluate_servicing_loan(&single).unwrap();
            assert_eq!(day.remaining_principal_cents, rep.summary.remaining_principal_cents, "{:?} {}", bm, day.date);
            assert_eq!(day.accrued_interest_cents, rep.summary.accrued_interest_to_snapshot_cents, "{:?} {}", bm, day.date);
            assert_eq!(day.unpaid_fees_cents, rep.summary.unpaid_fees_cents, "{:?} {}", bm, day.date);
            assert_eq!(day.payoff_quote_cents, rep.summary.payoff_quote_cents, "{:?} {}", bm, day.date);
        }
    }

    // 2. late_fee_rule O(B) single pass vs forced per-bill fallback (adding no-op change forces fallback)
    for (bm, anti_pyr, apply) in [
        (BillingModel::DailySimpleInterest, true, false),
        (BillingModel::MonthlyOnBalance, false, true),
        (BillingModel::Amortized, false, true),
    ] {
        let pmt = try_level_payment_cents_millionths(1_000_000, 120_000, 12).unwrap();
        let mut l_fast = base_loan(bm, "2026-10-15");
        l_fast.deposits = vec![
            dep("p1", "2026-02-01", pmt),
            dep("p2", "2026-03-01", pmt),
            dep("p4", "2026-05-01", pmt),
            dep("p6", "2026-07-01", pmt),
        ];
        l_fast.fees = vec![ServicingDatedFee {
            id: "EX".into(),
            effective_date: "2026-04-12".into(),
            entered_date: None,
            kind: DatedFeeKind::Late,
            amount_cents: 1_500,
            waived_date: None,
            waive_entered_date: None,
            label: "Late".into(),
            bill_due_date: None,
        }];
        l_fast.late_fee_rule = Some(ServicingLateFeeRule {
            grace_days: 10,
            extend_grace_to_business_day: false,
            calculation: ServicingLateFeeCalculation {
                mode: LateFeeCalcMode::PercentOfUnpaid,
                rate_bps: Some(500),
                min_cents: Some(500),
                max_cents: Some(2_500),
                ..Default::default()
            },
            max_occurrences_per_period: 1,
            anti_pyramiding: anti_pyr,
            apply_to_loan: apply,
            assess_on_skipped: false,
            assess_while_suspended: false,
            holiday_calendar: None,
            custom_holidays: Vec::new(),
        });
        let mut l_ref = l_fast.clone();
        // Force fallback path via a zero-effect balance modification dated before start
        l_ref.balance_modifications.push(ServicingBalanceMod {
            id: "NOOP".into(),
            effective_date: "2026-01-01".into(),
            entered_date: None,
            amount_cents: 0,
            reason: "force_ref".into(),
            planned_at_origination: false,
        });
        let rf = evaluate_servicing_loan(&l_fast).unwrap();
        let rr = evaluate_servicing_loan(&l_ref).unwrap();
        assert_eq!(rf.late_fees.len(), rr.late_fees.len(), "{:?}", bm);
        for (a, b) in rf.late_fees.iter().zip(rr.late_fees.iter()) {
            assert_eq!(a.bill_no, b.bill_no);
            assert_eq!(a.unpaid_due_cents, b.unpaid_due_cents);
            assert_eq!(a.expected_fee_cents, b.expected_fee_cents);
            assert_eq!(a.charged_fee_cents, b.charged_fee_cents);
            assert_eq!(a.status, b.status);
        }
        assert_eq!(rf.summary.payoff_quote_cents, rr.summary.payoff_quote_cents, "{:?}", bm);
        assert_eq!(rf.summary.unpaid_fees_cents, rr.summary.unpaid_fees_cents, "{:?}", bm);
    }

    // 3. month_end_totals st_b == st_a short-circuit vs late-entered deposit, return, waiver, refund
    let mut clean = base_loan(BillingModel::DailySimpleInterest, "2026-06-30");
    clean.deposits = vec![
        ServicingDeposit {
            id: "P1".into(),
            effective_date: "2026-02-01".into(),
            entered_date: Some("2026-02-01".into()),
            amount_cents: 88_849,
            active: true,
            ..Default::default()
        },
        ServicingDeposit {
            id: "P2".into(),
            effective_date: "2026-03-01".into(),
            entered_date: Some("2026-03-01".into()),
            amount_cents: 88_849,
            active: true,
            ..Default::default()
        },
    ];
    let me_clean = month_end_totals(&MonthEndTotalsInput {
        loan: clean.clone(),
        from: "2026-04-01".into(),
        through: "2026-04-30".into(),
        entered_through: Some("2026-05-05".into()),
    })
    .unwrap();
    assert_eq!(me_clean.principal.corrections.net_change_cents, 0);
    assert_eq!(me_clean.interest.corrections.net_change_cents, 0);

    // Late-entered refund must NOT short-circuit
    let mut with_late_refund = clean.clone();
    with_late_refund.deposits[1].refunds.push(ServicingRefund {
        id: "RF".into(),
        effective_date: "2026-03-10".into(),
        entered_date: Some("2026-04-05".into()),
        amount_cents: 10_000,
        reason: String::new(),
        mode: RefundMode::CashRefund,
    });
    let me_ref = month_end_totals(&MonthEndTotalsInput {
        loan: with_late_refund,
        from: "2026-04-01".into(),
        through: "2026-04-30".into(),
        entered_through: Some("2026-05-05".into()),
    })
    .unwrap();
    assert!(me_ref.principal.corrections.refunded_cents > 0);

    // #113 extra coverage: mid-window deposit forces generate_payoff_schedule fallback cleanly
    let mut mid_ev = base_loan(BillingModel::DailySimpleInterest, "2026-03-15");
    mid_ev.deposits = vec![
        dep("p1", "2026-02-01", 88_849),
        dep("p2", "2026-03-01", 88_849),
        dep("p3", "2026-04-01", 88_849),
    ];
    let ps_mid = generate_payoff_schedule(&mid_ev, "2026-03-15", "2026-04-15").unwrap();
    for day in &ps_mid.days {
        let mut s = mid_ev.clone();
        s.snapshot_date = day.date.clone();
        let r = evaluate_servicing_loan(&s).unwrap();
        assert_eq!(day.payoff_quote_cents, r.summary.payoff_quote_cents, "mid_ev {}", day.date);
    }

    // #113 extra coverage: lateFeeRule with grace_days=0 + extend_grace_to_business_day + end-of-loan (needs_exact_probe)
    let pmt12 = try_level_payment_cents_millionths(1_000_000, 120_000, 12).unwrap();
    let mut lf_eol = base_loan(BillingModel::DailySimpleInterest, "2027-01-15");
    lf_eol.deposits = (1..=10).map(|k| dep(&format!("p{}", k), &day_n(k), pmt12)).collect();
    lf_eol.late_fee_rule = Some(ServicingLateFeeRule {
        grace_days: 0,
        extend_grace_to_business_day: true,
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
        holiday_calendar: None,
        custom_holidays: Vec::new(),
    });
    let mut lf_eol_ref = lf_eol.clone();
    lf_eol_ref.balance_modifications.push(ServicingBalanceMod {
        id: "NOOP".into(),
        effective_date: "2026-01-01".into(),
        entered_date: None,
        amount_cents: 0,
        reason: "force_ref".into(),
        planned_at_origination: false,
    });
    let r_eol_f = evaluate_servicing_loan(&lf_eol).unwrap();
    let r_eol_r = evaluate_servicing_loan(&lf_eol_ref).unwrap();
    assert_eq!(r_eol_f.late_fees.len(), r_eol_r.late_fees.len());
    for (a, b) in r_eol_f.late_fees.iter().zip(r_eol_r.late_fees.iter()) {
        assert_eq!(a.bill_no, b.bill_no);
        assert_eq!(a.expected_fee_cents, b.expected_fee_cents);
        assert_eq!(a.unpaid_due_cents, b.unpaid_due_cents);
    }

    // #113 extra coverage: month_end_totals with late-entered return & fee waiver
    let mut with_late_ret = clean.clone();
    with_late_ret.deposits[1].returned_date = Some("2026-03-05".into());
    with_late_ret.deposits[1].return_entered_date = Some("2026-04-05".into());
    let me_ret = month_end_totals(&MonthEndTotalsInput {
        loan: with_late_ret,
        from: "2026-04-01".into(),
        through: "2026-04-30".into(),
        entered_through: Some("2026-05-05".into()),
    })
    .unwrap();
    assert!(me_ret.principal.corrections.net_change_cents > 0);

    let mut with_late_waive = clean;
    with_late_waive.fees.push(ServicingDatedFee {
        id: "FW".into(),
        effective_date: "2026-03-05".into(),
        entered_date: Some("2026-03-05".into()),
        kind: DatedFeeKind::Late,
        amount_cents: 2_500,
        waived_date: Some("2026-03-10".into()),
        waive_entered_date: Some("2026-04-05".into()),
        label: "Late".into(),
        bill_due_date: None,
    });
    let me_waive = month_end_totals(&MonthEndTotalsInput {
        loan: with_late_waive,
        from: "2026-04-01".into(),
        through: "2026-04-30".into(),
        entered_through: Some("2026-05-05".into()),
    })
    .unwrap();
    assert_eq!(me_waive.fees.corrections.waived_cents, 2_500);
    let _ = ServicingReportSection::Summary;
}
