//! Repeatable servicing throughput & regression benchmark (GitHub Issue #113).
//!
//! Run with:
//!   cargo run --release --example bench_servicing -p twinpencils-core
//!
//! Prints per-workload elapsed milliseconds and deterministic output checksums so
//! before/after runs prove bit-identical outputs alongside measured speedups.

use std::time::Instant;
use twinpencils_core::calendar::DayCountConvention;
use twinpencils_core::dsi::DsiInterestRoundingRule;
use twinpencils_core::fixed_monthly::try_level_payment_cents_millionths;
use twinpencils_core::rounding::RoundingMode;
use twinpencils_core::servicing::{
    evaluate_servicing_loan, evaluate_servicing_portfolio_with_options, generate_payoff_schedule,
    month_end_portfolio_totals, AllocationStrategy, BillingModel, DatedFeeKind,
    LateFeeCalcMode, MonthEndPortfolioTotalsInput, PartialMonthRule, PaymentFrequency,
    ServicingDatedFee, ServicingDeposit, ServicingLateFeeCalculation, ServicingLateFeeRule,
    ServicingLoanInput, ServicingPortfolioOptions, ServicingReportSection,
};

fn add_months_iso(y: i32, m: u8, d: u8, delta: i32) -> String {
    let total = y * 12 + (m as i32 - 1) + delta;
    let ny = total.div_euclid(12);
    let nm = (total.rem_euclid(12) + 1) as u8;
    format!("{:04}-{:02}-{:02}", ny, nm, d)
}

fn add_days_iso(start_y: i32, start_m: u8, start_d: u8, days: i64) -> String {
    let d = twinpencils_core::date::Ymd::new(start_y, start_m, start_d)
        .unwrap()
        .add_days(days);
    d.to_iso()
}

fn mk_monthly_loan(
    id: &str,
    bm: BillingModel,
    term_months: u32,
    snap_months: i32,
    paid_months: i32,
    late_every: Option<i32>,
) -> ServicingLoanInput {
    let pmt = try_level_payment_cents_millionths(1_000_000, 119_900, term_months).unwrap();
    let mut deposits = Vec::with_capacity(paid_months as usize);
    for k in 1..=paid_months {
        if let Some(le) = late_every {
            if k % le == 0 {
                continue;
            }
        }
        deposits.push(ServicingDeposit {
            id: format!("P{}", k),
            effective_date: add_months_iso(2020, 1, 15, k),
            amount_cents: pmt,
            active: true,
            ..Default::default()
        });
    }
    ServicingLoanInput {
        id: id.into(),
        name: id.into(),
        start_date: "2020-01-15".into(),
        snapshot_date: add_months_iso(2020, 1, 15, snap_months),
        principal_cents: 1_000_000,
        annual_rate_bps: 1199,
        annual_rate_pct: Some(11.99),
        term_months,
        billing_model: bm,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: if bm == BillingModel::DailySimpleInterest {
            DayCountConvention::Actual365
        } else {
            DayCountConvention::Thirty360
        },
        rounding_mode: RoundingMode::RoundHalfUp,
        deposits,
        ..Default::default()
    }
}

fn mk_weekly_loan_2080() -> ServicingLoanInput {
    let n = 2080u32;
    let mut deposits = Vec::with_capacity(400);
    for k in 1..=400i64 {
        if k % 25 == 0 {
            continue;
        }
        deposits.push(ServicingDeposit {
            id: format!("W{}", k),
            effective_date: add_days_iso(2020, 1, 1, k * 7),
            amount_cents: 50_000,
            active: true,
            ..Default::default()
        });
    }
    ServicingLoanInput {
        id: "W2080".into(),
        name: "W2080".into(),
        start_date: "2020-01-01".into(),
        snapshot_date: add_days_iso(2020, 1, 1, 405 * 7),
        principal_cents: 25_000_000,
        annual_rate_bps: 850,
        annual_rate_pct: Some(8.5),
        term_months: n,
        contract_payment_cents: Some(50_000),
        payment_frequency: PaymentFrequency::Weekly,
        billing_model: BillingModel::DailySimpleInterest,
        allocation_strategy: AllocationStrategy::Fifo,
        convention: DayCountConvention::Actual365,
        rounding_mode: RoundingMode::RoundHalfUp,
        deposits,
        ..Default::default()
    }
}

fn main() {
    println!("twinpencils-core bench_servicing (version {})", env!("CARGO_PKG_VERSION"));
    println!("==============================================================");

    // 1. Single loans: 36m & 360m across all 3 billing models (20 iterations each)
    let mut single_ck = 0i64;
    for term in [36u32, 360u32] {
        for bm in [
            BillingModel::DailySimpleInterest,
            BillingModel::MonthlyOnBalance,
            BillingModel::Amortized,
        ] {
            let loan = mk_monthly_loan("S", bm, term, (term / 2) as i32, (term / 2) as i32, None);
            let iters = if term == 36 { 50 } else { 10 };
            let t0 = Instant::now();
            for _ in 0..iters {
                let rep = evaluate_servicing_loan(&loan).unwrap();
                single_ck = single_ck.wrapping_add(rep.summary.payoff_quote_cents);
            }
            let ms = t0.elapsed().as_secs_f64() * 1000.0;
            println!(
                "single_{:3}m_{:21}: {:8.2} ms total ({:6.3} ms/loan)  ck={}",
                term,
                format!("{:?}", bm),
                ms,
                ms / iters as f64,
                single_ck
            );
        }
    }

    // 2. evaluate_servicing_portfolio_with_options: 200 mixed loans (default vs Summary only)
    let models = [
        BillingModel::DailySimpleInterest,
        BillingModel::MonthlyOnBalance,
        BillingModel::Amortized,
    ];
    let portfolio: Vec<ServicingLoanInput> = (0..200)
        .map(|i| mk_monthly_loan(&format!("L{}", i), models[i % 3], 60, 24, 24, Some(8)))
        .collect();
    let t0 = Instant::now();
    let pf_full = evaluate_servicing_portfolio_with_options(&portfolio, None);
    let ms_full = t0.elapsed().as_secs_f64() * 1000.0;
    let sum_opts = ServicingPortfolioOptions {
        include: Some(vec![ServicingReportSection::Summary]),
        certify: false,
    };
    let t1 = Instant::now();
    let pf_sum = evaluate_servicing_portfolio_with_options(&portfolio, Some(&sum_opts));
    let ms_sum = t1.elapsed().as_secs_f64() * 1000.0;
    assert_eq!(pf_full.totals.payoff_quote_cents, pf_sum.totals.payoff_quote_cents);
    println!(
        "portfolio_200_default          : {:8.2} ms  payoff_total={}",
        ms_full, pf_full.totals.payoff_quote_cents
    );
    println!(
        "portfolio_200_summary_only     : {:8.2} ms  payoff_total={}",
        ms_sum, pf_sum.totals.payoff_quote_cents
    );

    // 3. late_fee_rule: 360-bill monthly (180 elapsed) & 2,080-bill weekly (405 elapsed)
    for (label, mut base, anti_pyr, apply) in [
        (
            "latefee_360b_audit_antipyr",
            mk_monthly_loan("LF360A", BillingModel::DailySimpleInterest, 360, 180, 180, Some(10)),
            true,
            false,
        ),
        (
            "latefee_360b_apply_noap",
            mk_monthly_loan("LF360B", BillingModel::Amortized, 360, 180, 180, Some(10)),
            false,
            true,
        ),
        (
            "latefee_2080w_audit_antipyr",
            mk_weekly_loan_2080(),
            true,
            false,
        ),
    ] {
        base.fees.push(ServicingDatedFee {
            id: "EX1".into(),
            effective_date: add_months_iso(2020, 1, 15, 2),
            entered_date: None,
            kind: DatedFeeKind::Late,
            amount_cents: 1_500,
            waived_date: None,
            waive_entered_date: None,
            label: "Late".into(),
            bill_due_date: None,
        });
        base.late_fee_rule = Some(ServicingLateFeeRule {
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
        let t0 = Instant::now();
        let rep = evaluate_servicing_loan(&base).unwrap();
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        let lf_sum: i64 = rep.late_fees.iter().map(|c| c.expected_fee_cents).sum();
        println!(
            "{:31}: {:8.2} ms  checks={} expected_sum={} payoff={}",
            label,
            ms,
            rep.late_fees.len(),
            lf_sum,
            rep.summary.payoff_quote_cents
        );
    }

    // 4. 366-day generate_payoff_schedule across models & rounding rules
    let mut ps_dsi_pp = mk_monthly_loan("PS1", BillingModel::DailySimpleInterest, 60, 12, 12, None);
    ps_dsi_pp.interest_rounding_rule = DsiInterestRoundingRule::PerPayment;
    let mut ps_dsi_wbp = ps_dsi_pp.clone();
    ps_dsi_wbp.interest_rounding_rule = DsiInterestRoundingRule::WithinBillingPeriod;
    let mut ps_mob_w = mk_monthly_loan("PS2", BillingModel::MonthlyOnBalance, 60, 12, 12, None);
    ps_mob_w.partial_months = PartialMonthRule::Whole;
    let mut ps_mob_bd = ps_mob_w.clone();
    ps_mob_bd.partial_months = PartialMonthRule::ByDays;
    let ps_amort = mk_monthly_loan("PS3", BillingModel::Amortized, 60, 12, 12, None);

    for (label, loan) in [
        ("payoff_366d_dsi_per_payment", &ps_dsi_pp),
        ("payoff_366d_dsi_wbp", &ps_dsi_wbp),
        ("payoff_366d_mob_whole", &ps_mob_w),
        ("payoff_366d_mob_by_days", &ps_mob_bd),
        ("payoff_366d_amortized", &ps_amort),
    ] {
        let t0 = Instant::now();
        let sched = generate_payoff_schedule(loan, "2021-01-16", "2022-01-16").unwrap();
        let ms = t0.elapsed().as_secs_f64() * 1000.0;
        let ck: i64 = sched.days.iter().map(|d| d.payoff_quote_cents).sum();
        println!(
            "{:31}: {:8.2} ms  days={} sum_payoff={}",
            label,
            ms,
            sched.days.len(),
            ck
        );
    }

    // 5. month_end_portfolio_totals: 100 loans (no late entries vs mixed with late entries)
    let me_clean: Vec<serde_json::Value> = (0..100)
        .map(|i| {
            serde_json::to_value(mk_monthly_loan(
                &format!("M{}", i),
                models[i % 3],
                60,
                18,
                18,
                None,
            ))
            .unwrap()
        })
        .collect();
    let me_in_clean = MonthEndPortfolioTotalsInput {
        loans: me_clean.clone(),
        from: "2021-06-01".into(),
        through: "2021-06-30".into(),
        entered_through: Some("2021-07-05".into()),
    };
    let t0 = Instant::now();
    let r_clean = month_end_portfolio_totals(&me_in_clean).unwrap();
    let ms_clean = t0.elapsed().as_secs_f64() * 1000.0;
    println!(
        "month_end_100_no_late_entries  : {:8.2} ms  closing_prin={} closing_int={}",
        ms_clean, r_clean.principal.closing_cents, r_clean.interest.closing_cents
    );

    let mut me_mixed = me_clean;
    for (i, v) in me_mixed.iter_mut().enumerate() {
        if i % 4 == 0 {
            v["deposits"].as_array_mut().unwrap().push(serde_json::json!({
                "id": "LATE_ENT",
                "effectiveDate": "2021-05-20",
                "enteredDate": "2021-06-10",
                "amountCents": 10000,
                "active": true
            }));
        }
    }
    let me_in_mixed = MonthEndPortfolioTotalsInput {
        loans: me_mixed,
        from: "2021-06-01".into(),
        through: "2021-06-30".into(),
        entered_through: Some("2021-07-05".into()),
    };
    let t1 = Instant::now();
    let r_mixed = month_end_portfolio_totals(&me_in_mixed).unwrap();
    let ms_mixed = t1.elapsed().as_secs_f64() * 1000.0;
    println!(
        "month_end_100_mixed_late       : {:8.2} ms  closing_prin={} corr_prin={}",
        ms_mixed, r_mixed.principal.closing_cents, r_mixed.principal.corrections.net_change_cents
    );

    // 6. BigUint::div_rem via 480-month coprime sub-bps try_level_payment_cents_millionths
    let rates = [71_234i64, 113_789, 59_117, 179_831, 41_999];
    let t_pmt = Instant::now();
    let mut pmt_ck = 0i64;
    for i in 0..200 {
        let p = try_level_payment_cents_millionths(50_000_000 + i * 1_000, rates[i as usize % rates.len()], 480).unwrap();
        pmt_ck = pmt_ck.wrapping_add(p);
    }
    let ms_pmt = t_pmt.elapsed().as_secs_f64() * 1000.0;
    println!(
        "biguint_pmt_480m_200_calls     : {:8.2} ms  ck={}",
        ms_pmt, pmt_ck
    );
}
