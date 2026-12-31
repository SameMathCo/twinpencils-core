//! TwinPencils Core (by SameMath) — Single-source deterministic Rust financial engine.
//! Compiles to native backend binaries and WebAssembly (browser & Node).

pub mod bigint;
pub mod calendar;
pub mod closed_end;
pub mod commercial;
pub mod date;
pub mod dsi;
pub mod fee_ledger;
pub mod fixed_monthly;
pub mod formal_proofs;
pub mod mortgage;
pub mod revolving;
pub mod rounding;
pub mod servicing;
pub mod tila;
pub mod timing;
pub mod transaction_log;
pub mod verify;

/// Maximum supported monetary input amount in cents ($1,000,000,000,000.00 = $1 trillion).
/// Keeps exact micro-cent (10^6) and multi-decade calculations within signed 64-bit Rust integer
/// bounds (`i64`), failing closed on larger inputs.
///
/// Note for JavaScript/JSON consumers: while `MAX_MONETARY_CENTS` itself is well below IEEE-754
/// `Number.MAX_SAFE_INTEGER` (`2^53 - 1 = 9,007,199,254,740,991`), scaled micro-cent outputs
/// (`perDiemMicroCents`, `exactInterestMicroCents`) and extreme high-APR multi-decade totals can
/// exceed `2^53 - 1` for very large principals (e.g. `perDiemMicroCents > 2^53 - 1` above ~$3.24B
/// at 100,000 bps or ~$32.4B at 10,000 bps). Standard `JSON.parse` rounds numbers above `2^53 - 1`;
/// use raw JSON / `BigInt` parsing or lower principals when exact micro-cent JS integers are required.
pub const MAX_MONETARY_CENTS: i64 = 100_000_000_000_000;

#[inline]
fn overflow_err(label: &str) -> String {
    #[cfg(kani)]
    {
        let _ = label;
        String::new()
    }
    #[cfg(not(kani))]
    {
        format!("{label} overflows signed 64-bit integer bounds")
    }
}

pub(crate) fn i128_to_i64_checked(value: i128, label: &str) -> Result<i64, String> {
    i64::try_from(value).map_err(|_| overflow_err(label))
}

pub(crate) fn checked_add_i64(a: i64, b: i64, label: &str) -> Result<i64, String> {
    a.checked_add(b).ok_or_else(|| overflow_err(label))
}

pub(crate) fn checked_sub_i64(a: i64, b: i64, label: &str) -> Result<i64, String> {
    a.checked_sub(b).ok_or_else(|| overflow_err(label))
}

#[cfg(test)]
mod tests {
    use crate::calendar::{compare_calendars, days_30u_360, interest_cents_for_interval, DayCountConvention};
    use crate::date::Ymd;
    use crate::fixed_monthly::{calculate_fixed_monthly_value, level_payment_cents, FixedMonthlyOutcome};
    use crate::rounding::{
        compare_all_rounding_modes, infer_rounding_policy, round_rational, simulate_rounding_lifecycle,
        ResiduePolicy, RoundingMode, RoundingSimulationInput,
    };
    use crate::timing::{evaluate_payment_timing, AccrualStartConvention, TimingEvaluationInput};
    use crate::transaction_log::validate_transaction_log;
    use crate::verify::{verify_portfolio, Loan, LoanCase, LoanPayment, Posting};
    use serde_json::Value;
    use std::collections::HashMap;
    use std::fs;
    use std::path::PathBuf;

    fn repo_root() -> PathBuf {
        let manifest = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
        let bundled = manifest.join("tests/fixtures");
        if bundled.exists() {
            bundled
        } else {
            manifest.parent().unwrap().parent().unwrap().to_path_buf()
        }
    }

    #[test]
    fn golden_fixed_monthly_examples_and_errors_parity() {
        for rel in [
            "contracts/fixed-monthly/v1/examples.json",
            "contracts/fixed-monthly/v1/errors.json",
        ] {
            let path = repo_root().join(rel);
            let raw = fs::read_to_string(&path).expect("read fixed-monthly contract fixtures");
            let cases: Vec<Value> = serde_json::from_str(&raw).unwrap();
            assert!(!cases.is_empty());
            for case in cases {
                let name = case["name"].as_str().unwrap_or("unnamed");
                let actual = serde_json::to_value(calculate_fixed_monthly_value(&case["input"])).unwrap();
                assert_eq!(actual, case["expected"], "fixed-monthly mismatch on {} ({})", name, rel);
            }
        }
    }

    #[test]
    fn fee_ledger_retroactive_phantom_interest_and_remediation_parity() {
        use crate::fee_ledger::{
            compare_fee_ledger, replay_fee_ledger, FeeCalculationRule, FeeLedgerContract,
            FeeLedgerEvent, FeeLedgerInput, FeeRuleDefinition,
        };
        let mod_rule = FeeRuleDefinition {
            code: "MODIFICATION_FEE".into(),
            label: "Loan modification / recast fee".into(),
            category: "MODIFICATION".into(),
            policy: "PERMIT".into(),
            calculation: FeeCalculationRule {
                mode: "FLAT_CENTS".into(),
                flat_cents: Some(10_000),
                rate_bps: None,
                min_cents: None,
                max_cents: Some(10_000),
                tiers: None,
            },
            grace_days: None,
            max_occurrences_per_period: None,
            max_occurrences_lifetime: Some(2),
            anti_pyramiding: None,
            exempt_channels: None,
            capitalizes_to_principal: true,
            accrues_interest: true,
            description: None,
        };
        let pmt = level_payment_cents(300_000, 1800, 6); // 52658
        let mut events = vec![
            FeeLedgerEvent::Payment { id: "P01".into(), sequence: 1, effective_date: "2025-02-01".into(), period: 1, amount_cents: pmt, channel: None },
            FeeLedgerEvent::FeeAssess {
                id: "F01".into(),
                sequence: 2,
                effective_date: "2025-02-01".into(),
                period: 1,
                fee_code: "MODIFICATION_FEE".into(),
                amount_cents: 10_000,
                channel: None,
                reason: None,
            },
            FeeLedgerEvent::Payment { id: "P02".into(), sequence: 3, effective_date: "2025-03-01".into(), period: 2, amount_cents: pmt, channel: None },
            FeeLedgerEvent::Payment { id: "P03".into(), sequence: 4, effective_date: "2025-04-01".into(), period: 3, amount_cents: pmt, channel: None },
            FeeLedgerEvent::Payment { id: "P04".into(), sequence: 5, effective_date: "2025-05-01".into(), period: 4, amount_cents: pmt, channel: None },
            FeeLedgerEvent::FeeRefund {
                id: "R01".into(),
                sequence: 6,
                effective_date: "2025-05-01".into(),
                period: 4,
                fee_id: "F01".into(),
                amount_cents: 10_000,
                mode: "CREDIT_TO_PRINCIPAL".into(),
                reason: None,
            },
        ];
        let input = FeeLedgerInput {
            version: "fee-ledger.v1".into(),
            loan_id: "SYN-FEE-F5".into(),
            as_of: "2025-05-01".into(),
            contract: FeeLedgerContract {
                start_date: "2025-01-01".into(),
                principal_cents: 300_000,
                annual_rate_bps: 1800,
                term_months: 6,
                waterfall: "INTEREST_FEES_PRINCIPAL".into(),
                fee_rules: vec![mod_rule.clone()],
                annual_rate_pct: None,
            },
            events: events.clone(),
        };
        let res = replay_fee_ledger(&input);
        assert_eq!(res["status"], "CALCULATED");
        assert_eq!(res["retroactiveAudit"]["phantomInterestCents"], 458);
        assert_eq!(res["retroactiveAudit"]["fullyRemediated"], false);
        let verdict = compare_fee_ledger(&res, None);
        assert_eq!(verdict.status, "RETRO_INTEREST_UNREMEDIATED");

        // Now add exact -458c retroactive interest credit -> 0c drift!
        events.push(FeeLedgerEvent::InterestAdjust {
            id: "IA01".into(),
            sequence: 7,
            effective_date: "2025-05-01".into(),
            period: 4,
            amount_cents: -458,
            reference_fee_id: Some("F01".into()),
            reason: "FEE_REVERSAL_RETRO_INTEREST".into(),
        });
        let fixed = replay_fee_ledger(&FeeLedgerInput { events, ..input });
        assert_eq!(fixed["retroactiveAudit"]["fullyRemediated"], true);
        assert_eq!(fixed["retroactiveAudit"]["endingBalanceDriftCents"], 0);
        let verdict2 = compare_fee_ledger(&fixed, None);
        assert_eq!(verdict2.status, "CLEAN_MATCH");
    }

    #[test]
    fn golden_installments_v1_all_30_fixtures_parity() {
        let root = repo_root();
        let rules: Value = serde_json::from_str(
            &fs::read_to_string(root.join("products/fixed-installment/v1/rules.json")).unwrap(),
        )
        .unwrap();
        let inputs_dir = root.join("reference-data/installments/v1/inputs");
        let expected_dir = root.join("reference-data/installments/v1/expected");

        let mut count = 0usize;
        for entry in fs::read_dir(&inputs_dir).unwrap() {
            let entry = entry.unwrap();
            let fname = entry.file_name();
            let fname_str = fname.to_string_lossy();
            if !fname_str.ends_with(".json") {
                continue;
            }
            let input: Value = serde_json::from_str(&fs::read_to_string(entry.path()).unwrap()).unwrap();
            let expected: Value = serde_json::from_str(
                &fs::read_to_string(expected_dir.join(fname_str.as_ref())).unwrap(),
            )
            .unwrap();
            let actual = validate_transaction_log(&input, &rules);
            assert_eq!(actual, expected, "transaction-log parity failed on fixture {}", fname_str);
            count += 1;
        }
        assert!(count >= 25, "Expected >= 25 golden installment fixtures, found {}", count);
    }

    #[test]
    fn all_12_rounding_modes_and_forensics() {
        // Test 2.5 (even tie) and -2.5 (negative tie) across all 12 modes
        assert_eq!(round_rational(25, 10, RoundingMode::RoundUp), 3);
        assert_eq!(round_rational(25, 10, RoundingMode::RoundDown), 2);
        assert_eq!(round_rational(25, 10, RoundingMode::RoundHalfEven), 2);
        assert_eq!(round_rational(25, 10, RoundingMode::RoundHalfOdd), 3);
        assert_eq!(round_rational(25, 10, RoundingMode::RoundHalfUp), 3);
        assert_eq!(round_rational(25, 10, RoundingMode::RoundHalfDown), 2);
        assert_eq!(round_rational(-25, 10, RoundingMode::RoundHalfCeil), -2);
        assert_eq!(round_rational(-25, 10, RoundingMode::RoundHalfFloor), -3);
        assert_eq!(round_rational(21, 10, RoundingMode::RoundToOdd), 3); // sticky jam
        assert_eq!(round_rational(21, 10, RoundingMode::RoundToEven), 2);

        let cmp = compare_all_rounding_modes("12.345", 2).unwrap();
        assert_eq!(cmp.rows.len(), 12);

        // Forensics recovers FlushAtThreshold + RoundHalfEven cleanly
        let sim = simulate_rounding_lifecycle(&RoundingSimulationInput {
            principal_cents: 1_000_000,
            annual_rate_bps: 777,
            term_months: 6,
            mode: RoundingMode::RoundDown,
            residue_policy: ResiduePolicy::FlushAtThreshold,
            annual_rate_pct: None,
            contract_payment_cents: None,
        })
        .unwrap();
        let obs: Vec<i64> = sim.periods.iter().map(|p| p.billed_interest_cents).collect();
        let forensics = infer_rounding_policy(1_000_000, 777, 6, &obs).unwrap();
        assert!(forensics
            .exact_matches
            .iter()
            .any(|m| m.mode == RoundingMode::RoundDown && m.residue_policy == ResiduePolicy::FlushAtThreshold));
    }

    #[test]
    fn calendar_conventions_isda_and_leap_year_accuracy() {
        // 30/360 (SIA) Feb EOM rule: Feb 28 2025 -> Mar 31 2025 = 30 days
        assert_eq!(
            days_30u_360(Ymd::parse("2025-02-28").unwrap(), Ymd::parse("2025-03-31").unwrap()),
            30
        );
        // ACTUAL/ACTUAL leap year 2024: $36,600 at 10% for 31 days = $310.00 (31000 cents)
        let int_2024 = interest_cents_for_interval(
            3_660_000,
            1000,
            Ymd::parse("2024-01-01").unwrap(),
            Ymd::parse("2024-02-01").unwrap(),
            DayCountConvention::ActualActual,
            RoundingMode::RoundHalfEven,
        );
        assert_eq!(int_2024, 31_000);

        // Anchor preservation: Jan 28 -> Feb 28 -> Mar 28 (NOT Mar 31)
        let report = compare_calendars("2025-01-28", "2025-03-28", 1_000_000, 1000, RoundingMode::RoundHalfEven).unwrap();
        assert_eq!(report.anchor_schedule_preview[0], "2025-01-28");
        assert_eq!(report.anchor_schedule_preview[1], "2025-02-28");
        assert_eq!(report.anchor_schedule_preview[2], "2025-03-28");

        // EOM-to-EOM monthsBetween
        assert_eq!(
            Ymd::parse("2025-01-31").unwrap().months_between(Ymd::parse("2025-02-28").unwrap()),
            1
        );
    }

    #[test]
    fn payment_timing_holiday_cutoff_and_day0_vs_day1() {
        // Friday 2025-07-03 after 17:00 cutoff -> July 4 is US Federal Holiday -> rolls to Monday 2025-07-07!
        let report = evaluate_payment_timing(&TimingEvaluationInput {
            origination_date: "2025-07-01".into(),
            period_end_date: "2025-08-01".into(),
            payment_captured_at: "2025-07-03T18:30:00-05:00".into(),
            principal_cents: 10_000_000,
            payment_amount_cents: 5_000_000,
            annual_rate_bps: 1200,
            cutoff_hour: 17,
            cutoff_minute: 0,
            accrual_start: AccrualStartConvention::Day0InclusiveHalfOpen,
            ledger_tz_offset_minutes: None,
            custom_holidays: vec![],
            annual_rate_pct: None,
            convention: None,
            holiday_calendar: crate::timing::HolidayCalendar::default(),
        })
        .unwrap();
        let cutoff = report.outcomes.iter().find(|o| format!("{:?}", o.rule) == "CutoffTimeRollover").unwrap();
        assert_eq!(cutoff.effective_date, "2025-07-07");
        assert!(cutoff.delta_vs_zeroth_hour_cents > 0);
    }

    #[test]
    fn portfolio_verifier_lp103_split_receipt_parity() {
        let mut reported = HashMap::new();
        reported.insert("P01".into(), Posting { interest: 37.5, fees: 0.0, principal: 62.5, balance: 4937.5 });
        reported.insert("P02".into(), Posting { interest: 0.0, fees: 0.0, principal: 337.26, balance: 4600.24 });
        reported.insert("P03".into(), Posting { interest: 34.5, fees: 0.0, principal: 402.76, balance: 4197.48 });
        reported.insert("P04".into(), Posting { interest: 31.48, fees: 0.0, principal: 405.78, balance: 3791.7 });
        reported.insert("P05".into(), Posting { interest: 28.44, fees: 0.0, principal: 408.82, balance: 3382.88 });

        let case = LoanCase {
            loan: Loan {
                id: "LP-103".into(),
                loan_amount: 5000.0,
                annual_interest_rate: 0.09,
                term: 12,
                start_date: "2025-01-01".into(),
                payments: vec![
                    LoanPayment { id: "P01".into(), date: "2025-02-01".into(), amount: 100.0, principal_only: false },
                    LoanPayment { id: "P02".into(), date: "2025-02-05".into(), amount: 337.26, principal_only: false },
                    LoanPayment { id: "P03".into(), date: "2025-03-01".into(), amount: 437.26, principal_only: false },
                    LoanPayment { id: "P04".into(), date: "2025-04-01".into(), amount: 437.26, principal_only: false },
                    LoanPayment { id: "P05".into(), date: "2025-05-01".into(), amount: 437.26, principal_only: false },
                ],
                ..Default::default()
            },
            reported,
            seed: None,
        };
        let report = verify_portfolio(&[case], "2025-05-01").unwrap();
        assert_eq!(report.flagged, 0);
        assert_eq!(report.affected, 0.0);
        assert_eq!(level_payment_cents(300_000, 1200, 6), 51_765);
        assert!(matches!(
            calculate_fixed_monthly_value(&serde_json::json!({"version": "fixed-monthly.v1"})),
            FixedMonthlyOutcome::Err(_)
        ));
    }

    #[test]
    fn adversarial_edge_cases_panic_guards_tz_shift_and_additivity() {
        use crate::calendar::{calculate_payoff_quote, check_calendar_additivity};
        use crate::fee_ledger::{
            compare_fee_ledger, replay_fee_ledger, FeeLedgerContract, FeeLedgerEvent,
            FeeLedgerInput,
        };
        use crate::fixed_monthly::build_fixed_monthly_schedule;
        use crate::timing::infer_payment_timing_rule;

        // 1. Malformed CALCULATED result never panics in compare_fee_ledger
        let malformed = serde_json::json!({"status": "CALCULATED", "totals": null});
        let verdict = compare_fee_ledger(&malformed, None);
        assert_eq!(verdict.status, "POLICY_BLOCKED");

        // 2. Invalid waterfall & invalid refund mode fail closed
        let bad_wf = replay_fee_ledger(&FeeLedgerInput {
            version: "fee-ledger.v1".into(),
            loan_id: "BAD-WF".into(),
            as_of: "2025-02-01".into(),
            contract: FeeLedgerContract {
                start_date: "2025-01-01".into(),
                principal_cents: 100_000,
                annual_rate_bps: 1200,
                term_months: 6,
                waterfall: "BOGUS_WATERFALL".into(),
                fee_rules: vec![],
                annual_rate_pct: None,
            },
            events: vec![],
        });
        assert_eq!(bad_wf["status"], "INVALID_INPUT");

        let bad_refund = replay_fee_ledger(&FeeLedgerInput {
            version: "fee-ledger.v1".into(),
            loan_id: "BAD-REF".into(),
            as_of: "2025-02-01".into(),
            contract: FeeLedgerContract {
                start_date: "2025-01-01".into(),
                principal_cents: 100_000,
                annual_rate_bps: 1200,
                term_months: 6,
                waterfall: "INTEREST_FEES_PRINCIPAL".into(),
                fee_rules: vec![],
                annual_rate_pct: None,
            },
            events: vec![FeeLedgerEvent::FeeRefund {
                id: "R1".into(),
                sequence: 1,
                effective_date: "2025-02-01".into(),
                period: 1,
                fee_id: "F1".into(),
                amount_cents: 100,
                mode: "INVALID_MODE".into(),
                reason: None,
            }],
        });
        assert_eq!(bad_refund["status"], "INVALID_INPUT");

        // 3. Extreme 360-month & high-rate schedules never go negative on closing balance
        for (p, bps, term) in [(100, 1200, 360), (10_000, 9500, 12), (35_000_000, 650, 360)] {
            let sched = build_fixed_monthly_schedule(Ymd::parse("2025-01-01").unwrap(), p, bps, term);
            assert!(sched.schedule.iter().all(|r| r.closing_cents >= 0 && r.principal_cents >= 0));
            assert_eq!(sched.schedule.last().unwrap().closing_cents, 0);
        }

        // 4. Timezone shift across midnight into July 4th holiday (11:30 PM Pacific -> 01:30 AM Eastern July 4 -> Mon July 7!)
        let tz_input = TimingEvaluationInput {
            origination_date: "2025-07-01".into(),
            period_end_date: "2025-08-01".into(),
            payment_captured_at: "2025-07-03T23:30:00-07:00".into(),
            principal_cents: 10_000_000,
            payment_amount_cents: 5_000_000,
            annual_rate_bps: 1200,
            cutoff_hour: 17,
            cutoff_minute: 0,
            accrual_start: AccrualStartConvention::Day0InclusiveHalfOpen,
            ledger_tz_offset_minutes: Some(-300), // EST (-05:00)
            custom_holidays: vec![],
            annual_rate_pct: None,
            convention: None,
            holiday_calendar: crate::timing::HolidayCalendar::default(),
        };
        let tz_rep = evaluate_payment_timing(&tz_input).unwrap();
        assert!(tz_rep.timezone_shifted_date);
        assert!(tz_rep.captured_date_is_holiday);
        assert!(tz_rep.ledger_local_timestamp.starts_with("2025-07-04T01:30:00"));
        let cutoff = tz_rep.outcomes.iter().find(|o| format!("{:?}", o.rule) == "CutoffTimeRollover").unwrap();
        assert_eq!(cutoff.effective_date, "2025-07-07");

        // Timing forensics: exact match AND unlawful hold detection
        let foren_ok = infer_payment_timing_rule(&tz_input, cutoff.total_interest_cents).unwrap();
        assert!(!foren_ok.exact_matches.is_empty());
        let foren_hold = infer_payment_timing_rule(&tz_input, cutoff.total_interest_cents + 5000).unwrap();
        assert!(foren_hold.exact_matches.is_empty());
        assert!(!foren_hold.diagnosis.to_lowercase().contains("unlawful"));
        assert!(foren_hold.diagnosis.contains("higher than all six modeled posting rules"));

        // 5. Interval additivity across Jan 31 AND across leap/common Dec 31 -> Jan 1 boundary
        let add_31 = check_calendar_additivity("2025-01-30", "2025-01-31", "2025-02-01").unwrap();
        for row in &add_31.rows {
            if matches!(row.convention, DayCountConvention::ThirtyActual | DayCountConvention::ActualActual | DayCountConvention::Actual360 | DayCountConvention::Actual365 | DayCountConvention::Thirty360) {
                assert!(row.days_additive && row.fraction_additive, "non-additive {:?}", row.convention);
            }
        }
        let add_year = check_calendar_additivity("2024-12-15", "2025-01-01", "2025-01-15").unwrap();
        for row in &add_year.rows {
            assert!(row.fraction_additive, "cross-year fraction non-additive {:?}", row.convention);
        }

        // 6. Leap-year 2024 Feb 28 vs Feb 29 in 30/360 (SIA)
        assert_eq!(
            days_30u_360(Ymd::parse("2024-02-28").unwrap(), Ymd::parse("2024-03-31").unwrap()),
            33 // 2024-02-28 is NOT Feb EOM in leap year 2024!
        );
        assert_eq!(
            days_30u_360(Ymd::parse("2024-02-29").unwrap(), Ymd::parse("2024-03-31").unwrap()),
            30 // 2024-02-29 IS Feb EOM -> maps to 30!
        );

        // 7. Payoff quote exact per-diem & total
        let quote = calculate_payoff_quote(
            3_660_000,
            1000,
            "2024-01-01",
            "2024-02-01",
            DayCountConvention::ActualActual,
            RoundingMode::RoundHalfEven,
            2500,
        )
        .unwrap();
        assert_eq!(quote.accrual_days, 31);
        assert_eq!(quote.accrued_interest_cents, 31_000);
        assert_eq!(quote.per_diem_micro_cents, 1_000_000_000); // $10.00/day = 1000¢ = 1,000,000,000 µ¢
        assert_eq!(quote.total_payoff_cents, 3_693_500);
    }

    #[test]
    fn dsi_leap_year_rate_change_and_no_negative_amortization() {
        use crate::dsi::{replay_dsi_loan, DsiInput, DsiRateSegment, DsiReceipt};

        // 2024 leap-year loan with mid-interval rate cut AND an interest-shortfall payment
        let report = replay_dsi_loan(&DsiInput {
            start_date: "2024-01-01".into(),
            principal_cents: 3_660_000, // $36,600
            annual_rate_bps: 1000,      // 10% -> $10/day in 2024
            convention: DayCountConvention::ActualActual,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: vec![DsiRateSegment {
                effective_date: "2024-02-15".into(),
                annual_rate_bps: 500, // drops to 5% mid-interval,
                ..Default::default()
            }],
            payments: vec![
                // P1: 31 days @ 10% = $310.00 accrued, borrower pays only $200.00 -> $110.00 unpaid interest carried, principal UNCHANGED!
                DsiReceipt { id: "P1".into(), date: "2024-02-01".into(), amount_cents: 20_000, ..Default::default() },
                // P2: Feb 1 -> Feb 15 (14d @ 10% = $140) + Feb 15 -> Mar 1 (15d @ 5% = $75) = $215 accrued + $110 prior = $325 due
                DsiReceipt { id: "P2".into(), date: "2024-03-01".into(), amount_cents: 100_000, ..Default::default() },
            ],
            as_of: Some("2024-03-01".into()),
            ..Default::default()
        })
        .unwrap();

        assert_eq!(report.steps[0].accrued_interest_cents, 31_000);
        assert_eq!(report.steps[0].applied_interest_cents, 20_000);
        assert_eq!(report.steps[0].applied_principal_cents, 0);
        assert_eq!(report.steps[0].closing_principal_cents, 3_660_000); // zero negative amortization!
        assert_eq!(report.steps[0].closing_unpaid_interest_cents, 11_000);
        assert!(report.steps[0].shortfall_carried);

        assert_eq!(report.steps[1].accrued_interest_cents, 21_500); // $140 + $75 exact leap-year split!
        assert_eq!(report.steps[1].applied_interest_cents, 32_500); // $110 carry + $215 current
        assert_eq!(report.steps[1].applied_principal_cents, 67_500);
        assert_eq!(report.steps[1].closing_unpaid_interest_cents, 0);
        assert_eq!(report.ending_principal_cents, 3_592_500);
    }

    #[test]
    fn property_invariants_across_randomized_loans_calendars_and_roundings() {
        use crate::dsi::{replay_dsi_loan, DsiInput, DsiReceipt};
        use crate::fixed_monthly::build_fixed_monthly_schedule;

        // Deterministic LCG PRNG (zero external crates)
        let mut seed: u64 = 0x5EED_CAFE_1234_5678;
        let mut next_u64 = || -> u64 {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            seed >> 16
        };

        // 1. 200 randomized fixed-monthly schedules: conservation of principal & non-negativity
        for _ in 0..200 {
            let principal = ((next_u64() % 50_000_000) + 10_000) as i64;
            let bps = (next_u64() % 3_500) as i64;
            let term = ((next_u64() % 360) + 1) as u32;
            let sched = build_fixed_monthly_schedule(Ymd::new(2025, 1, 1).unwrap(), principal, bps, term);
            assert_eq!(sched.schedule.len(), term as usize);
            let mut sum_prin = 0i64;
            let mut sum_int = 0i64;
            for row in &sched.schedule {
                assert!(row.opening_cents >= 0 && row.closing_cents >= 0 && row.principal_cents >= 0);
                assert_eq!(row.opening_cents - row.principal_cents, row.closing_cents);
                assert_eq!(row.principal_cents + row.interest_cents, row.payment_cents);
                sum_prin += row.principal_cents;
                sum_int += row.interest_cents;
            }
            assert_eq!(sum_prin, principal);
            assert_eq!(sum_int, sched.total_interest_cents);
            assert_eq!(sched.schedule.last().unwrap().closing_cents, 0);
        }

        // 2. Rounding mode bounds & exact integer identity across 200 signed rationals
        for _ in 0..200 {
            let num = (next_u64() % 200_000) as i128 - 100_000;
            let den = ((next_u64() % 97) + 1) as i128;
            let floor_v = round_rational(num, den, RoundingMode::RoundFloor);
            let ceil_v = round_rational(num, den, RoundingMode::RoundCeil);
            assert!(ceil_v - floor_v <= 1);
            for mode in RoundingMode::ALL {
                let r = round_rational(num, den, mode);
                assert!(r >= floor_v && r <= ceil_v, "out of [floor, ceil] for {:?}", mode);
            }
        }

        // 3. Gregorian civil-date epoch bijection across 10,000 consecutive days (1998..2026)
        let base = Ymd::new(1998, 1, 1).unwrap().to_epoch_days();
        for offset in 0..10_000 {
            let d = Ymd::from_epoch_days(base + offset);
            assert_eq!(d.to_epoch_days(), base + offset);
            assert_eq!(Ymd::parse(&d.to_iso()), Some(d));
        }

        // 4. 100 randomized DSI histories: zero negative amortization & exact balance accounting
        for _ in 0..100 {
            let principal = ((next_u64() % 5_000_000) + 50_000) as i64;
            let bps = ((next_u64() % 2_400) + 100) as i64;
            let start = Ymd::new(2024, 1, 1).unwrap();
            let mut cur = start;
            let mut payments = Vec::new();
            for i in 1..=6 {
                cur = cur.add_days(((next_u64() % 40) + 5) as i64);
                let amt = ((next_u64() % 200_000) + 5_000) as i64;
                payments.push(DsiReceipt { id: format!("P{}", i), date: cur.to_iso(), amount_cents: amt, ..Default::default() });
            }
            let rep = replay_dsi_loan(&DsiInput {
                start_date: start.to_iso(),
                principal_cents: principal,
                annual_rate_bps: bps,
                convention: DayCountConvention::ActualActual,
                rounding_mode: RoundingMode::RoundHalfEven,
                rate_changes: vec![],
                payments,
                as_of: None,
                ..Default::default()
            })
            .unwrap();
            for s in &rep.steps {
                assert!(s.closing_principal_cents <= s.opening_principal_cents);
                assert_eq!(s.opening_principal_cents - s.applied_principal_cents, s.closing_principal_cents);
                assert!(s.applied_interest_cents + s.applied_principal_cents <= s.payment_cents);
            }
        }
    }

    #[test]
    fn tila_apr_and_servicing_command_center_all_strategies_and_time_travel() {
        use crate::servicing::{
            evaluate_servicing_loan, AllocationStrategy, BillingModel, ServicingBalanceMod,
            ServicingDeposit, ServicingFeeItem, ServicingLoanInput, ServicingRateOverride,
            ServicingRefund,
        };

        let base = ServicingLoanInput {
            id: "SRV-1001".into(),
            name: "Flagship Serviced Loan".into(),
            description: "Synthetic command-center loan".into(),
            start_date: "2025-01-01".into(),
            snapshot_date: "2025-04-15".into(),
            principal_cents: 1_200_000, // $12,000
            annual_rate_bps: 1200,      // 12%
            term_months: 12,
            term_extension_months: 0,
            origination_fee_cents: 24_000, // $240 prepaid finance charge -> APR > 12%!
            billing_model: BillingModel::Amortized,
            allocation_strategy: AllocationStrategy::Fifo,
            convention: DayCountConvention::Thirty360,
            rounding_mode: RoundingMode::RoundHalfEven,
            custom_waterfall: vec![],
            rate_overrides: vec![ServicingRateOverride {
                effective_date: "2025-03-01".into(),
                annual_rate_bps: 600,
                label: "Hardship 6% step".into(),
                ..Default::default()
            }],
            payment_overrides: vec![],
            balance_modifications: vec![ServicingBalanceMod {
                id: "BM-1".into(),
                effective_date: "2025-02-15".into(),
                amount_cents: -50_000, // $500 principal curtailment
                reason: "Curtailment".into(),
                ..Default::default()
            }],
            per_term_fees: vec![ServicingFeeItem {
                period: 2,
                fee_cents: 2500,
                label: "Late fee".into(),
                ..Default::default()
            }],
            payment_frequency: crate::servicing::PaymentFrequency::Monthly,
            interest_only_periods: 0,
            balloon_payment_cents: None,
            rate_floor_bps: None,
            rate_cap_bps: None,
            skipped_periods: vec![],
            due_date_overrides: vec![],
            convert_excess_to_principal: false,
            pre_bill_days: 0,
            deposits: vec![
                ServicingDeposit {
                    id: "D01".into(),
                    effective_date: "2025-02-01".into(),
                    clearing_date: Some("2025-02-01".into()),
                    amount_cents: 106_619,
                    channel: "ACH".into(),
                    active: true,
                    is_adhoc_refund: false,
                    refunds: vec![],
                    note: "On-time M1".into(),
                    ..Default::default()
                },
                ServicingDeposit {
                    id: "D02".into(),
                    effective_date: "2025-03-05".into(),
                    clearing_date: Some("2025-03-05".into()),
                    amount_cents: 60_000,
                    channel: "PORTAL".into(),
                    active: true,
                    is_adhoc_refund: false,
                    refunds: vec![ServicingRefund {
                        id: "RF-1".into(),
                        effective_date: "2025-03-10".into(),
                        amount_cents: 10_000,
                        reason: "Partial reversal".into(),
                        ..Default::default()
                    }],
                    note: "Partial M2".into(),
                    ..Default::default()
                },
            ],
            ..Default::default()
        };

        let rep = evaluate_servicing_loan(&base).unwrap();
        // Per 12 CFR § 1026.17(b) (Issue #3), TILA disclosure reflects origination terms only:
        // $12,000 origination principal minus $240 origination fee = $11,760 amount financed (post-origination mods & late fees excluded).
        assert_eq!(rep.tila.amount_financed_cents, 1_176_000);
        assert!(rep.tila.finance_charge_cents > 0);
        assert!(rep.tila.annual_percentage_rate_pct > 10.0);
        // Highlights & Time Travel at 2025-04-15: Bill 1 PAID, Bill 2 partial/past due, Bill 3 past due
        assert_eq!(rep.bills[0].status, "PAID");
        assert!(rep.highlights.is_past_due);
        assert!(rep.highlights.has_rate_overrides);
        assert!(rep.highlights.has_balance_modifications);
        assert!(rep.highlights.has_refunds);
        assert_eq!(rep.summary.total_refunded_cents, 10_000);
        assert_eq!(rep.deposit_traces[1].net_applied_cents, 50_000);
        assert_eq!(rep.deposit_traces[1].bill_allocations.len(), 1);
        assert_eq!(rep.deposit_traces[1].bill_allocations[0].bill_no, 2);
        assert_eq!(rep.deposit_traces[1].refunds.len(), 1);
        assert!(rep.deposit_traces[1].loan_principal_after_cents < rep.deposit_traces[1].loan_principal_before_cents);

        // Time-travel backwards to 2025-02-01: D02 & refund have not happened yet, NOT past due!
        let mut past = base.clone();
        past.snapshot_date = "2025-02-01".into();
        let past_rep = evaluate_servicing_loan(&past).unwrap();
        assert!(!past_rep.highlights.is_past_due);
        assert_eq!(past_rep.summary.total_refunded_cents, 0);
        assert!(!past_rep.deposit_traces[1].applied_as_of_snapshot);

        // Verify LIFO, CustomOrder, and EqualDistribution all execute deterministically
        for strat in [
            AllocationStrategy::Lifo,
            AllocationStrategy::CustomOrder,
            AllocationStrategy::EqualDistribution,
        ] {
            let mut s = base.clone();
            s.allocation_strategy = strat;
            if strat == AllocationStrategy::CustomOrder {
                s.custom_waterfall = vec!["INTEREST".into(), "PRINCIPAL".into(), "FEES".into()];
            }
            let r = evaluate_servicing_loan(&s).unwrap();
            assert_eq!(r.bills.len(), 12);
        }
    }

    #[test]
    fn dsi_three_view_reamortization_and_extended_servicing_constructs() {
        use crate::dsi::{evaluate_dsi_three_view, DsiReamortInput, DsiReceipt};
        use crate::servicing::{
            evaluate_servicing_loan, AllocationStrategy, BillingModel, PaymentFrequency,
            ServicingDeposit, ServicingDueDateOverride, ServicingLoanInput, ServicingRateOverride,
        };

        // 1. 3-View DSI Re-Amortization:
        // Term 1 paid 5 days early (2025-01-27 -> 26 days on ACT/365), Term 2 delinquent as of 2025-03-15
        // -> First unpaid term (Term 2) gets extended DSI days from Jan 27 to Mar 1 (33 days) and 0 principal!
        // -> Future terms (Terms 4..12) re-amortize remaining balance to $0 at maturity.
        let dsi_rep = evaluate_dsi_three_view(&DsiReamortInput {
            start_date: "2025-01-01".into(),
            as_of_date: "2025-03-15".into(),
            principal_cents: 1_000_000,
            annual_rate_bps: 1200,
            annual_rate_pct: None,
            term_months: 12,
            convention: DayCountConvention::Actual365,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: vec![],
            payments: vec![DsiReceipt {
                id: "P1".into(),
                date: "2025-01-27".into(),
                amount_cents: 88_849,
                ..Default::default()
            }],
        })
        .unwrap();
        assert_eq!(dsi_rep.current_active_term, Some(3));
        assert_eq!(dsi_rep.paid_term_count, 1);
        assert_eq!(dsi_rep.delinquent_term_count, 1);
        assert_eq!(dsi_rep.rows[0].term_status, "PAID");
        assert_eq!(dsi_rep.rows[0].actual_dsi_days, Some(26));
        assert_eq!(dsi_rep.rows[1].term_status, "DELINQUENT");
        assert!(dsi_rep.rows[1].is_delinquent);
        assert_eq!(dsi_rep.rows[1].re_amortized_principal_cents, 0);
        // Extended DSI days: 2025-01-27 to 2025-03-01 = 33 days!
        assert_eq!(dsi_rep.rows[1].re_amortized_dsi_days, 33);
        assert_eq!(dsi_rep.rows[1].re_amortized_end_balance_cents, dsi_rep.rows[1].re_amortized_start_balance_cents);
        assert!(dsi_rep.rows[2].is_current_active_term);
        assert_eq!(dsi_rep.rows.last().unwrap().re_amortized_end_balance_cents, 0);

        // 2. Hybrid Interest-Only + Balloon + Rate Collar + Skipped Payment Holiday + Due-Date Shift + Excess-to-Principal
        let hybrid = ServicingLoanInput {
            id: "SRV-HYBRID".into(),
            name: "Hybrid IO Balloon Collar Loan".into(),
            description: "Tests documented PRD constructs".into(),
            start_date: "2025-01-01".into(),
            snapshot_date: "2025-02-05".into(),
            principal_cents: 1_000_000,
            annual_rate_bps: 1200,
            term_months: 12,
            term_extension_months: 0,
            origination_fee_cents: 0,
            billing_model: BillingModel::Amortized,
            allocation_strategy: AllocationStrategy::Fifo,
            convention: DayCountConvention::Thirty360,
            rounding_mode: RoundingMode::RoundHalfEven,
            custom_waterfall: vec![],
            rate_overrides: vec![ServicingRateOverride {
                effective_date: "2025-05-01".into(),
                annual_rate_bps: 2000, // Would be 20%, clamped to rate_cap_bps = 1500 (15%)!
                label: "Rate reset capped".into(),
                ..Default::default()
            }],
            payment_overrides: vec![],
            balance_modifications: vec![],
            per_term_fees: vec![],
            payment_frequency: PaymentFrequency::Monthly,
            interest_only_periods: 2,
            balloon_payment_cents: Some(400_000),
            rate_floor_bps: Some(600),
            rate_cap_bps: Some(1500),
            skipped_periods: vec![4],
            due_date_overrides: vec![ServicingDueDateOverride {
                period: 3,
                due_date: "2025-04-10".into(),
                reason: "Borrower payday alignment".into(),
            }],
            convert_excess_to_principal: true,
            pre_bill_days: 10,
            deposits: vec![ServicingDeposit {
                id: "D1".into(),
                effective_date: "2025-02-01".into(),
                clearing_date: None,
                amount_cents: 50_000, // Bill 1 IO is $100 (10,000¢); extra $400 converts to principal!
                channel: "ACH".into(),
                active: true,
                is_adhoc_refund: false,
                refunds: vec![],
                note: "IO + curtailment".into(),
                ..Default::default()
            }],
            ..Default::default()
        };
        let rep = evaluate_servicing_loan(&hybrid).unwrap();
        assert!(rep.highlights.has_interest_only);
        assert!(rep.highlights.has_balloon);
        assert!(rep.highlights.has_skipped_periods);
        assert!(rep.highlights.has_due_date_overrides);
        assert!(rep.highlights.has_pre_bill_days);
        // Pre-bill 10 days: Bill 1 (due 2025-02-01) opens 2025-01-22; Bill 2 (due 2025-03-01) opens 2025-02-19
        assert_eq!(rep.bills[0].open_date, "2025-01-22");
        assert_eq!(rep.bills[1].open_date, "2025-02-19");
        // Snapshot 2025-02-20 opens Bill 2 early before its 2025-03-01 due date!
        let mut pre_bill_snap = hybrid.clone();
        pre_bill_snap.snapshot_date = "2025-02-20".into();
        let pb_rep = evaluate_servicing_loan(&pre_bill_snap).unwrap();
        assert_eq!(pb_rep.bills[1].status, "OPEN");
        // Periods 1 & 2 are interest-only (zero scheduled principal)
        assert_eq!(rep.bills[0].scheduled_principal_cents, 0);
        assert_eq!(rep.bills[1].scheduled_principal_cents, 0);
        // Period 3 shifted due date honored
        assert_eq!(rep.bills[2].due_date, "2025-04-10");
        // Period 4 skipped payment holiday: $0 due, deferred interest rolled into period 5
        assert_eq!(rep.bills[3].total_due_cents, 0);
        assert!(rep.bills[4].scheduled_interest_cents > rep.bills[0].scheduled_interest_cents);
        // Rate collar enforced: Period 6 rate clamped to 1500 bps (not 2000 bps)
        assert_eq!(rep.bills[5].annual_rate_bps, 1500);
        // Maturity bill closes loan cleanly to $0 (includes $4,000 balloon)
        assert!(rep.bills[11].scheduled_principal_cents >= 400_000);
        assert_eq!(rep.bills[11].closing_balance_cents, 0);
        // Excess-to-principal converted extra cash beyond Bill 1 directly into principal
        assert_eq!(rep.deposit_traces[0].unallocated_excess_cents, 0);
        assert_eq!(rep.deposit_traces[0].allocated_principal_cents, 40_000);
        assert_eq!(rep.summary.remaining_principal_cents, 960_000);

        // 3. Multi-frequency schedule (Bi-Weekly 26/yr)
        let mut biweekly = hybrid.clone();
        biweekly.payment_frequency = PaymentFrequency::BiWeekly;
        biweekly.interest_only_periods = 0;
        biweekly.balloon_payment_cents = None;
        biweekly.skipped_periods = vec![];
        biweekly.due_date_overrides = vec![];
        biweekly.deposits = vec![];
        let bw = evaluate_servicing_loan(&biweekly).unwrap();
        assert_eq!(bw.bills[0].due_date, "2025-01-15");
        assert_eq!(bw.bills[1].due_date, "2025-01-29");
        assert_eq!(bw.bills.last().unwrap().closing_balance_cents, 0);
    }

    #[test]
    fn formal_proofs_certify_servicing_loan_and_schedule_conservation() {
        use crate::formal_proofs::{
            certify_servicing_loan, verify_fixed_schedule_conservation, PROOF_CERTIFICATE_VERSION,
        };
        use crate::servicing::{
            AllocationStrategy, BillingModel, PaymentFrequency, ServicingDeposit, ServicingLoanInput,
        };

        let loan = ServicingLoanInput {
            id: "PROOF-CORE-1".into(),
            name: "Formal Proof Certification Fixture".into(),
            description: "Synthetic 12-month loan certifying Tier-1 formal invariants".into(),
            start_date: "2025-01-01".into(),
            snapshot_date: "2025-03-01".into(),
            principal_cents: 1_000_000,
            annual_rate_bps: 1200,
            term_months: 12,
            term_extension_months: 0,
            origination_fee_cents: 0,
            billing_model: BillingModel::Amortized,
            allocation_strategy: AllocationStrategy::Fifo,
            convention: DayCountConvention::Thirty360,
            rounding_mode: RoundingMode::RoundHalfEven,
            custom_waterfall: vec![],
            rate_overrides: vec![],
            payment_overrides: vec![],
            balance_modifications: vec![],
            per_term_fees: vec![],
            deposits: vec![ServicingDeposit {
                id: "DEP-P1".into(),
                effective_date: "2025-02-01".into(),
                clearing_date: None,
                amount_cents: 88_849,
                channel: "ACH".into(),
                active: true,
                is_adhoc_refund: false,
                refunds: vec![],
                note: "On-time payment".into(),
                ..Default::default()
            }],
            payment_frequency: PaymentFrequency::Monthly,
            interest_only_periods: 0,
            balloon_payment_cents: None,
            rate_floor_bps: None,
            rate_cap_bps: None,
            skipped_periods: vec![],
            due_date_overrides: vec![],
            convert_excess_to_principal: false,
            pre_bill_days: 0,
            ..Default::default()
        };

        let cert = certify_servicing_loan(&loan).expect("certify loan");
        assert_eq!(cert.version, PROOF_CERTIFICATE_VERSION);
        assert_eq!(cert.status, "CERTIFIED");
        assert!(cert.all_invariants_proved);
        assert_eq!(cert.invariants.len(), 7);
        assert!(cert.invariants.iter().all(|c| c.passed));
        assert!(cert.invariants.iter().any(|c| c.id == "INV_PAYOFF_CONSERVATION"));
        assert!(cert.invariants.iter().any(|c| c.id == "INV_SCHEDULE_CONSERVATION"));
        assert!(verify_fixed_schedule_conservation(
            Ymd::new(2025, 1, 1).unwrap(),
            1_000_000,
            1200,
            12
        ));
    }

    #[test]
    fn release_overflow_and_boundary_inputs_fail_closed() {
        use crate::calendar::{calculate_payoff_quote, compare_calendars, try_interest_cents_for_interval};
        use crate::dsi::{evaluate_dsi_three_view, replay_dsi_loan, DsiInput, DsiReamortInput, DsiReceipt};
        use crate::fee_ledger::{replay_fee_ledger, FeeLedgerContract, FeeLedgerEvent, FeeLedgerInput};
        use crate::fixed_monthly::try_build_fixed_monthly_schedule;
        use crate::rounding::{infer_rounding_policy, simulate_rounding_lifecycle, RoundingSimulationInput};
        use crate::servicing::{
            evaluate_servicing_loan, AllocationStrategy, BillingModel, PaymentFrequency, ServicingLoanInput,
        };
        use crate::timing::{evaluate_payment_timing, infer_payment_timing_rule, AccrualStartConvention, TimingEvaluationInput};
        use crate::MAX_MONETARY_CENTS;

        const JS_MAX_SAFE_INT: i64 = 9_007_199_254_740_991;
        let start = Ymd::new(2025, 1, 1).unwrap();

        // 1. Exact boundary MAX_MONETARY_CENTS ($1 trillion) succeeds without negative wrap
        let max_sched = try_build_fixed_monthly_schedule(start, MAX_MONETARY_CENTS, 10_000, 360)
            .expect("MAX_MONETARY_CENTS schedule must succeed");
        assert!(max_sched.regular_payment_cents > 0);
        assert!(max_sched.total_interest_cents > 0);
        assert!(max_sched.total_payment_cents > MAX_MONETARY_CENTS);

        let max_payoff = calculate_payoff_quote(
            MAX_MONETARY_CENTS,
            100_000,
            "2025-01-01",
            "2025-02-01",
            DayCountConvention::Thirty360,
            RoundingMode::RoundHalfEven,
            MAX_MONETARY_CENTS,
        )
        .expect("MAX_MONETARY_CENTS payoff must succeed");
        assert!(max_payoff.per_diem_micro_cents > 0);
        assert!(max_payoff.accrued_interest_cents > 0);
        assert!(max_payoff.total_payoff_cents > MAX_MONETARY_CENTS);

        let max_round = simulate_rounding_lifecycle(&RoundingSimulationInput {
            principal_cents: MAX_MONETARY_CENTS,
            annual_rate_bps: 10_000,
            term_months: 360,
            mode: RoundingMode::RoundHalfEven,
            residue_policy: crate::rounding::ResiduePolicy::FlushAtThreshold,
            annual_rate_pct: None,
            contract_payment_cents: None,
        })
        .expect("MAX_MONETARY_CENTS rounding lifecycle must succeed");
        assert!(max_round.total_interest_cents > 0);
        assert!(max_round.periods.iter().all(|p| p.exact_interest_micro_cents >= 0));

        // 2. Boundary + 1, JS_MAX_SAFE_INT, and i64::MAX must all fail closed with Err(...)
        for &bad_principal in &[MAX_MONETARY_CENTS + 1, JS_MAX_SAFE_INT, i64::MAX, i64::MIN, 0, -1] {
            assert!(
                try_build_fixed_monthly_schedule(start, bad_principal, 1200, 12).is_err(),
                "try_build_fixed_monthly_schedule must reject {}",
                bad_principal
            );
            assert!(
                simulate_rounding_lifecycle(&RoundingSimulationInput {
                    principal_cents: bad_principal,
                    annual_rate_bps: 10_000,
                    term_months: 360,
                    mode: RoundingMode::RoundHalfEven,
                    residue_policy: crate::rounding::ResiduePolicy::Swallowed,
                    annual_rate_pct: None,
                    contract_payment_cents: None,
                })
                .is_err(),
                "simulate_rounding_lifecycle must reject {}",
                bad_principal
            );
            assert!(
                infer_rounding_policy(bad_principal, 1200, 12, &[100]).is_err(),
                "infer_rounding_policy must reject {}",
                bad_principal
            );
            assert!(
                replay_dsi_loan(&DsiInput {
                    start_date: "2025-01-01".into(),
                    principal_cents: bad_principal,
                    annual_rate_bps: 1200,
                    convention: DayCountConvention::Actual365,
                    rounding_mode: RoundingMode::RoundHalfEven,
                    rate_changes: vec![],
                    payments: vec![],
                    as_of: Some("2025-02-01".into()),
                    ..Default::default()
                })
                .is_err(),
                "replay_dsi_loan must reject {}",
                bad_principal
            );
            assert!(
                evaluate_dsi_three_view(&DsiReamortInput {
                    start_date: "2025-01-01".into(),
                    as_of_date: "2025-02-01".into(),
                    principal_cents: bad_principal,
                    annual_rate_bps: 1200,
                    term_months: 12,
                    convention: DayCountConvention::Actual365,
                    rounding_mode: RoundingMode::RoundHalfEven,
                    rate_changes: vec![],
                    payments: vec![],
                    annual_rate_pct: None,
                })
                .is_err(),
                "evaluate_dsi_three_view must reject {}",
                bad_principal
            );
            assert!(
                evaluate_payment_timing(&TimingEvaluationInput {
                    origination_date: "2025-01-01".into(),
                    period_end_date: "2025-02-01".into(),
                    principal_cents: bad_principal,
                    annual_rate_bps: 1200,
                    payment_amount_cents: 10_000,
                    payment_captured_at: "2025-01-15T12:00:00Z".into(),
                    ledger_tz_offset_minutes: Some(0),
                    cutoff_hour: 17,
                    cutoff_minute: 0,
                    accrual_start: AccrualStartConvention::Day0InclusiveHalfOpen,
                    custom_holidays: vec![],
                    annual_rate_pct: None,
                    convention: None,
                    holiday_calendar: crate::timing::HolidayCalendar::default(),
                })
                .is_err(),
                "evaluate_payment_timing must reject {}",
                bad_principal
            );
            assert!(
                evaluate_servicing_loan(&ServicingLoanInput {
                    id: "OVF-1".into(),
                    name: "Overflow Test".into(),
                    description: "Boundary rejection".into(),
                    start_date: "2025-01-01".into(),
                    snapshot_date: "2025-02-01".into(),
                    principal_cents: bad_principal,
                    annual_rate_bps: 1200,
                    term_months: 12,
                    term_extension_months: 0,
                    origination_fee_cents: 0,
                    billing_model: BillingModel::Amortized,
                    allocation_strategy: AllocationStrategy::Fifo,
                    convention: DayCountConvention::Thirty360,
                    rounding_mode: RoundingMode::RoundHalfEven,
                    custom_waterfall: vec![],
                    rate_overrides: vec![],
                    payment_overrides: vec![],
                    balance_modifications: vec![],
                    per_term_fees: vec![],
                    deposits: vec![],
                    payment_frequency: PaymentFrequency::Monthly,
                    interest_only_periods: 0,
                    balloon_payment_cents: None,
                    rate_floor_bps: None,
                    rate_cap_bps: None,
                    skipped_periods: vec![],
                    due_date_overrides: vec![],
                    convert_excess_to_principal: false,
                    pre_bill_days: 0,
                    ..Default::default()
                })
                .is_err(),
                "evaluate_servicing_loan must reject {}",
                bad_principal
            );
        }

        for &bad_nonneg in &[MAX_MONETARY_CENTS + 1, JS_MAX_SAFE_INT, i64::MAX, i64::MIN, -1] {
            assert!(
                calculate_payoff_quote(
                    bad_nonneg,
                    100_000,
                    "2000-01-01",
                    "2100-01-01",
                    DayCountConvention::Thirty360,
                    RoundingMode::RoundHalfEven,
                    0,
                )
                .is_err(),
                "calculate_payoff_quote must reject principal {}",
                bad_nonneg
            );
            assert!(
                calculate_payoff_quote(
                    100_000,
                    1200,
                    "2025-01-01",
                    "2025-02-01",
                    DayCountConvention::Thirty360,
                    RoundingMode::RoundHalfEven,
                    bad_nonneg,
                )
                .is_err(),
                "calculate_payoff_quote must reject unpaid_fees {}",
                bad_nonneg
            );
            assert!(
                compare_calendars(
                    "2025-01-01",
                    "2026-01-01",
                    bad_nonneg,
                    100_000,
                    RoundingMode::RoundHalfEven,
                )
                .is_err(),
                "compare_calendars must reject {}",
                bad_nonneg
            );
        }

        // 3. Extreme multi-millennium span / i64::MAX direct call to checked interval helper fails closed
        assert!(try_interest_cents_for_interval(
            i64::MAX,
            100_000,
            Ymd::new(2000, 1, 1).unwrap(),
            Ymd::new(2100, 1, 1).unwrap(),
            DayCountConvention::Thirty360,
            RoundingMode::RoundHalfEven,
        )
        .is_err());

        // 4. Timing forensics with i64::MIN observed interest fails closed instead of overflowing delta
        let valid_timing = TimingEvaluationInput {
            origination_date: "2025-01-01".into(),
            period_end_date: "2025-02-01".into(),
            principal_cents: 1_000_000,
            annual_rate_bps: 1200,
            payment_amount_cents: 100_000,
            payment_captured_at: "2025-01-15T12:00:00Z".into(),
            ledger_tz_offset_minutes: Some(0),
            cutoff_hour: 17,
            cutoff_minute: 0,
            accrual_start: AccrualStartConvention::Day0InclusiveHalfOpen,
            custom_holidays: vec![],
            annual_rate_pct: None,
            convention: None,
            holiday_calendar: crate::timing::HolidayCalendar::default(),
        };
        assert!(infer_payment_timing_rule(&valid_timing, i64::MIN).is_err());

        // 5. DSI receipt > MAX_MONETARY_CENTS fails closed
        assert!(replay_dsi_loan(&DsiInput {
            start_date: "2025-01-01".into(),
            principal_cents: 100_000,
            annual_rate_bps: 1200,
            convention: DayCountConvention::Actual365,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: vec![],
            payments: vec![DsiReceipt {
                id: "P1".into(),
                date: "2025-01-15".into(),
                amount_cents: MAX_MONETARY_CENTS + 1,
                ..Default::default()
            }],
            as_of: Some("2025-02-01".into()),
            ..Default::default()
        })
        .is_err());

        // 6. Fee ledger InterestAdjust with i64::MAX returns structured INVALID_INPUT instead of wrapping
        let fee_res = replay_fee_ledger(&FeeLedgerInput {
            version: "fee-ledger.v1".into(),
            loan_id: "OVF-FEE-1".into(),
            as_of: "2025-02-01".into(),
            contract: FeeLedgerContract {
                start_date: "2025-01-01".into(),
                principal_cents: 100_000,
                annual_rate_bps: 1200,
                term_months: 12,
                waterfall: "INTEREST_FEES_PRINCIPAL".into(),
                fee_rules: vec![],
                annual_rate_pct: None,
            },
            events: vec![FeeLedgerEvent::InterestAdjust {
                id: "ADJ-1".into(),
                sequence: 1,
                effective_date: "2025-01-15".into(),
                period: 1,
                amount_cents: i64::MAX,
                reason: "Overflow probe".into(),
                reference_fee_id: None,
            }],
        });
        assert_eq!(fee_res["status"], "INVALID_INPUT");
        assert_eq!(fee_res["code"], "CONTRACT");

        // 7. Exact independent-audit probes: $34T per-diem wrap threshold, 105-year SAFE_MAX wrap,
        //    certify_servicing_loan must fail closed (NEVER report CERTIFIED), and zero/negative terms
        const AUDIT_34T_CENTS: i64 = 3_400_000_000_000_000;
        assert!(calculate_payoff_quote(
            AUDIT_34T_CENTS,
            10_000,
            "2024-01-01",
            "2024-02-01",
            DayCountConvention::Thirty360,
            RoundingMode::RoundHalfEven,
            0,
        )
        .is_err());
        assert!(calculate_payoff_quote(
            JS_MAX_SAFE_INT,
            4_000,
            "2024-01-01",
            "2024-02-01",
            DayCountConvention::Thirty360,
            RoundingMode::RoundHalfEven,
            0,
        )
        .is_err());
        assert!(calculate_payoff_quote(
            JS_MAX_SAFE_INT,
            100_000,
            "2024-01-01",
            "2129-01-01",
            DayCountConvention::Thirty360,
            RoundingMode::RoundHalfEven,
            0,
        )
        .is_err());
        assert!(compare_calendars(
            "2024-01-01",
            "2129-01-01",
            JS_MAX_SAFE_INT,
            100_000,
            RoundingMode::RoundHalfEven,
        )
        .is_err());
        assert!(replay_dsi_loan(&DsiInput {
            start_date: "2024-01-01".into(),
            principal_cents: JS_MAX_SAFE_INT,
            annual_rate_bps: 100_000,
            convention: DayCountConvention::Actual365,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: vec![],
            payments: vec![],
            as_of: Some("2129-01-01".into()),
            ..Default::default()
        })
        .is_err());

        // certify_servicing_loan must reject SAFE_MAX and i64::MAX (never return CERTIFIED)
        for &bad_p in &[JS_MAX_SAFE_INT, i64::MAX, -100_000, 0] {
            let bad_loan = ServicingLoanInput {
                id: "AUDIT-CERT-OVF".into(),
                name: "Audit Cert Overflow".into(),
                description: "Must never certify wrapped result".into(),
                start_date: "2025-01-01".into(),
                snapshot_date: "2025-02-01".into(),
                principal_cents: bad_p,
                annual_rate_bps: 10_000,
                term_months: 360,
                term_extension_months: 0,
                origination_fee_cents: 0,
                billing_model: BillingModel::Amortized,
                allocation_strategy: AllocationStrategy::Fifo,
                convention: DayCountConvention::Thirty360,
                rounding_mode: RoundingMode::RoundHalfEven,
                custom_waterfall: vec![],
                rate_overrides: vec![],
                payment_overrides: vec![],
                balance_modifications: vec![],
                per_term_fees: vec![],
                deposits: vec![],
                payment_frequency: PaymentFrequency::Monthly,
                interest_only_periods: 0,
                balloon_payment_cents: None,
                rate_floor_bps: None,
                rate_cap_bps: None,
                skipped_periods: vec![],
                due_date_overrides: vec![],
                convert_excess_to_principal: false,
                pre_bill_days: 0,
                ..Default::default()
            };
            assert!(
                crate::formal_proofs::certify_servicing_loan(&bad_loan).is_err(),
                "certify_servicing_loan must fail closed for principal {}",
                bad_p
            );
        }

        // Valid $1T loan certifies cleanly with non-negative summary & 5 passed invariants
        let max_valid_loan = ServicingLoanInput {
            id: "AUDIT-CERT-1T".into(),
            name: "1T Valid Certification".into(),
            description: "Boundary valid $1T loan".into(),
            start_date: "2025-01-01".into(),
            snapshot_date: "2025-02-01".into(),
            principal_cents: MAX_MONETARY_CENTS,
            annual_rate_bps: 10_000,
            term_months: 12,
            term_extension_months: 0,
            origination_fee_cents: 0,
            billing_model: BillingModel::Amortized,
            allocation_strategy: AllocationStrategy::Fifo,
            convention: DayCountConvention::Thirty360,
            rounding_mode: RoundingMode::RoundHalfEven,
            custom_waterfall: vec![],
            rate_overrides: vec![],
            payment_overrides: vec![],
            balance_modifications: vec![],
            per_term_fees: vec![],
            deposits: vec![],
            payment_frequency: PaymentFrequency::Monthly,
            interest_only_periods: 0,
            balloon_payment_cents: None,
            rate_floor_bps: None,
            rate_cap_bps: None,
            skipped_periods: vec![],
            due_date_overrides: vec![],
            convert_excess_to_principal: false,
            pre_bill_days: 0,
            ..Default::default()
        };
        let cert_1t = crate::formal_proofs::certify_servicing_loan(&max_valid_loan)
            .expect("$1T loan should certify cleanly");
        assert_eq!(cert_1t.status, "CERTIFIED");
        assert!(cert_1t.all_invariants_proved);
        assert_eq!(cert_1t.invariants.len(), 7);

        // verify_fixed_schedule_conservation returns false (fail-closed, no panic) on bad inputs
        assert!(!crate::formal_proofs::verify_fixed_schedule_conservation(start, i64::MAX, 1200, 12));
        assert!(!crate::formal_proofs::verify_fixed_schedule_conservation(start, -100_000, 1200, 12));
        assert!(!crate::formal_proofs::verify_fixed_schedule_conservation(start, 100_000, 0, 0));
        assert!(crate::formal_proofs::verify_fixed_schedule_conservation(start, MAX_MONETARY_CENTS, 10_000, 360));

        // Zero-term and negative-rate rejection on try_build_fixed_monthly_schedule & try_level_payment_cents
        assert!(try_build_fixed_monthly_schedule(start, 100_000, 0, 0).is_err());
        assert!(try_build_fixed_monthly_schedule(start, 100_000, -1, 12).is_err());
        assert!(try_build_fixed_monthly_schedule(start, 100_000, 10_001, 12).is_err());
        assert!(try_build_fixed_monthly_schedule(start, 100_000, 1200, 361).is_err());
        assert!(crate::fixed_monthly::try_level_payment_cents(-100_000, 1200, 12).is_err());
        assert!(crate::fixed_monthly::try_level_payment_cents(100_000, 1200, 0).is_err());

        // Extreme 10,000-year calendar additivity span must succeed without i128 overflow
        let add_10ky = crate::calendar::check_calendar_additivity("0001-01-01", "5000-01-01", "9999-12-31")
            .expect("10,000-year additivity check must not overflow i128");
        assert_eq!(add_10ky.rows.len(), 7);

        // Direct legacy non-Result functions must panic loudly instead of silently wrapping in debug & release
        assert!(std::panic::catch_unwind(|| {
            crate::fixed_monthly::build_fixed_monthly_schedule(start, i64::MAX, 1200, 12)
        })
        .is_err());
        assert!(std::panic::catch_unwind(|| {
            crate::fixed_monthly::build_fixed_monthly_schedule(start, -100_000, 1200, 12)
        })
        .is_err());
        assert!(std::panic::catch_unwind(|| {
            crate::fixed_monthly::build_fixed_monthly_schedule(start, 100_000, 0, 0)
        })
        .is_err());
        assert!(std::panic::catch_unwind(|| {
            crate::fixed_monthly::level_payment_cents(-100_000, 1200, 12)
        })
        .is_err());
        assert!(std::panic::catch_unwind(|| {
            crate::calendar::interest_cents_for_interval(
                i64::MAX,
                100_000,
                Ymd::new(2024, 1, 1).unwrap(),
                Ymd::new(2129, 1, 1).unwrap(),
                DayCountConvention::Thirty360,
                RoundingMode::RoundHalfEven,
            )
        })
        .is_err());
    }

    #[test]
    fn v4_audit_residual_overflow_and_bounds_fail_closed() {
        use crate::fee_ledger::{
            compare_fee_ledger, replay_fee_ledger, validate_fee_rule, FeeCalculationRule, FeeLedgerContract,
            FeeLedgerEvent, FeeLedgerInput, FeeRuleDefinition, ServicerFeeStatement,
        };
        use crate::servicing::{
            evaluate_servicing_loan, AllocationStrategy, BillingModel, PaymentFrequency, ServicingDeposit,
            ServicingLoanInput, ServicingRefund,
        };
        use crate::verify::{verify_loan, verify_portfolio, Loan, LoanCase, LoanPayment, Posting};
        use crate::MAX_MONETARY_CENTS;

        // P1-1a: 35-digit tiny fraction must NOT overflow i128 or emit corrupted "+-0.0208"
        let tiny = compare_all_rounding_modes("0.00000000000000000000000000000000001", 0)
            .expect("35-digit tiny fraction should compute exact delta via den/mult cancellation");
        assert_eq!(tiny.rows.len(), 12);
        assert!(tiny.rows.iter().all(|r| !r.delta.contains("+-")));
        let up_row = tiny.rows.iter().find(|r| r.mode == RoundingMode::RoundUp).unwrap();
        assert_eq!(up_row.rounded, "1");
        assert_eq!(up_row.delta, "+1.0000");

        // P1-1b: Near-i128::MAX decimal where rounded_int * den > i128::MAX must fail closed with Err
        assert!(compare_all_rounding_modes("17014118346046923173168730371588410572.7", 0).is_err());
        assert!(compare_all_rounding_modes("0.000000000000000000000000000000000000001", 0).is_err());

        // P1-2: compare_fee_ledger with i64::MIN statement must fail closed as POLICY_BLOCKED (no wrap/panic)
        let fl_ok = replay_fee_ledger(&FeeLedgerInput {
            version: "fee-ledger.v1".into(),
            loan_id: "FL-AUDIT".into(),
            as_of: "2025-02-01".into(),
            contract: FeeLedgerContract {
                start_date: "2025-01-01".into(),
                principal_cents: 100_000,
                annual_rate_bps: 1200,
                term_months: 12,
                waterfall: "INTEREST_FEES_PRINCIPAL".into(),
                fee_rules: vec![],
                annual_rate_pct: None,
            },
            events: vec![],
        });
        let cmp = compare_fee_ledger(
            &fl_ok,
            Some(&ServicerFeeStatement {
                source: "S".into(),
                reported_ending_principal_cents: i64::MIN,
                reported_total_interest_cents: i64::MIN,
                reported_net_fees_cents: 0,
                reported_interest_adjust_cents: 0,
            }),
        );
        assert_eq!(cmp.status, "POLICY_BLOCKED");
        assert!(cmp.headline.contains("ARITHMETIC_OVERFLOW"));
        assert_eq!(cmp.ending_principal_delta_cents, None);
        assert_eq!(cmp.interest_delta_cents, None);

        // P1-4a: 95,000 valid $1T deposits in evaluate_servicing_loan must fail closed (no negative wrap)
        let deps: Vec<ServicingDeposit> = (0..95_000)
            .map(|i| ServicingDeposit {
                id: format!("D{}", i),
                effective_date: "2025-02-01".into(),
                clearing_date: None,
                amount_cents: MAX_MONETARY_CENTS,
                channel: "ACH".into(),
                active: true,
                is_adhoc_refund: false,
                refunds: vec![],
                note: String::new(),
                ..Default::default()
            })
            .collect();
        let ovp_loan = ServicingLoanInput {
            id: "OVP-95K".into(),
            name: "Multi-deposit overflow".into(),
            description: "95,000 $1T deposits".into(),
            start_date: "2025-01-01".into(),
            snapshot_date: "2025-03-01".into(),
            principal_cents: 100_000,
            annual_rate_bps: 1200,
            term_months: 12,
            term_extension_months: 0,
            origination_fee_cents: 0,
            billing_model: BillingModel::Amortized,
            allocation_strategy: AllocationStrategy::Fifo,
            convention: DayCountConvention::Thirty360,
            rounding_mode: RoundingMode::RoundHalfEven,
            custom_waterfall: vec![],
            rate_overrides: vec![],
            payment_overrides: vec![],
            balance_modifications: vec![],
            per_term_fees: vec![],
            deposits: deps,
            payment_frequency: PaymentFrequency::Monthly,
            interest_only_periods: 0,
            balloon_payment_cents: None,
            rate_floor_bps: None,
            rate_cap_bps: None,
            skipped_periods: vec![],
            due_date_overrides: vec![],
            convert_excess_to_principal: false,
            pre_bill_days: 0,
            ..Default::default()
        };
        assert!(evaluate_servicing_loan(&ovp_loan).is_err());
        assert!(crate::formal_proofs::certify_servicing_loan(&ovp_loan).is_err());

        // P1-4b: fee_ledger capitalized principal exceeding MAX_MONETARY_CENTS fails closed with INVALID_INPUT
        let fl_cap = replay_fee_ledger(&FeeLedgerInput {
            version: "fee-ledger.v1".into(),
            loan_id: "FL-CAP".into(),
            as_of: "2025-02-01".into(),
            contract: FeeLedgerContract {
                start_date: "2025-01-01".into(),
                principal_cents: 100_000,
                annual_rate_bps: 1200,
                term_months: 12,
                waterfall: "INTEREST_FEES_PRINCIPAL".into(),
                fee_rules: vec![FeeRuleDefinition {
                    code: "CUSTOM:BIG".into(),
                    label: "Big Fee".into(),
                    category: "OTHER".into(),
                    policy: "PERMIT".into(),
                    calculation: FeeCalculationRule {
                        mode: "FLAT_CENTS".into(),
                        flat_cents: Some(MAX_MONETARY_CENTS),
                        rate_bps: None,
                        min_cents: None,
                        max_cents: None,
                        tiers: None,
                    },
                    grace_days: None,
                    max_occurrences_per_period: None,
                    max_occurrences_lifetime: None,
                    anti_pyramiding: None,
                    exempt_channels: None,
                    capitalizes_to_principal: true,
                    accrues_interest: false,
                    description: None,
                }],
                annual_rate_pct: None,
            },
            events: vec![FeeLedgerEvent::FeeAssess {
                id: "F1".into(),
                sequence: 1,
                effective_date: "2025-01-15".into(),
                period: 1,
                fee_code: "CUSTOM:BIG".into(),
                amount_cents: MAX_MONETARY_CENTS,
                channel: None,
                reason: None,
            }],
        });
        assert_eq!(fl_cap["status"], "INVALID_INPUT");

        // P2-6: verify_loan and verify_portfolio are consistent for a $600B loan with -$600B reported balance
        let mut reported = HashMap::new();
        reported.insert(
            "P1".to_string(),
            Posting {
                interest: 6_000_000_000.0,
                fees: 0.0,
                principal: 47_309_273_171.73,
                balance: -600_000_000_000.0,
            },
        );
        let case_600b = LoanCase {
            loan: Loan {
                id: "V600B".into(),
                loan_amount: 600_000_000_000.0,
                annual_interest_rate: 0.12,
                term: 12,
                start_date: "2025-01-01".into(),
                payments: vec![LoanPayment {
                    id: "P1".into(),
                    date: "2025-02-01".into(),
                    amount: 53_309_273_171.73,
                    principal_only: false,
                }],
                ..Default::default()
            },
            reported,
            seed: None,
        };
        let vl = verify_loan(&case_600b, "2025-03-01").expect("verify_loan $600B succeeds");
        let vp = verify_portfolio(&[case_600b], "2025-03-01").expect("verify_portfolio $600B must also succeed");
        assert!((vl.ending_balance_delta.abs() - vp.affected).abs() < 0.01);

        // P2-7a: validate_fee_rule rejects flatCents > MAX_MONETARY_CENTS
        let bad_rule = FeeRuleDefinition {
            code: "CUSTOM:HUGE".into(),
            label: "Huge".into(),
            category: "OTHER".into(),
            policy: "PERMIT".into(),
            calculation: FeeCalculationRule {
                mode: "FLAT_CENTS".into(),
                flat_cents: Some(i64::MAX),
                rate_bps: None,
                min_cents: None,
                max_cents: None,
                tiers: None,
            },
            grace_days: None,
            max_occurrences_per_period: None,
            max_occurrences_lifetime: None,
            anti_pyramiding: None,
            exempt_channels: None,
            capitalizes_to_principal: false,
            accrues_interest: false,
            description: None,
        };
        assert!(validate_fee_rule(&bad_rule).is_some());

        // P2-7b: evaluate_servicing_loan rejects negative refund amountCents (no silent clamp to 0)
        let mut neg_ref_loan = ovp_loan;
        neg_ref_loan.id = "NEG-REF".into();
        neg_ref_loan.deposits = vec![ServicingDeposit {
            id: "D1".into(),
            effective_date: "2025-02-01".into(),
            clearing_date: None,
            amount_cents: 10_000,
            channel: "ACH".into(),
            active: true,
            is_adhoc_refund: false,
            refunds: vec![ServicingRefund {
                id: "R1".into(),
                effective_date: "2025-02-02".into(),
                amount_cents: -5_000,
                reason: "Negative refund".into(),
                ..Default::default()
            }],
            note: String::new(),
            ..Default::default()
        }];
        assert!(evaluate_servicing_loan(&neg_ref_loan).is_err());
    }

    #[test]
    fn v4_boundary_inventory_all_14_cases_fail_closed() {
        use crate::bigint::BigUint;
        use crate::dsi::{evaluate_dsi_three_view, DsiReamortInput};
        use crate::fee_ledger::{
            replay_fee_ledger, FeeCalculationRule, FeeLedgerContract, FeeLedgerEvent,
            FeeLedgerInput, FeeRuleDefinition,
        };
        use crate::fixed_monthly::try_build_fixed_monthly_schedule;
        use crate::formal_proofs::certify_servicing_loan;
        use crate::rounding::round_rational;
        use crate::servicing::{
            evaluate_servicing_loan, AllocationStrategy, BillingModel, PaymentFrequency,
            ServicingDeposit, ServicingLoanInput,
        };
        use crate::tila::{
            generate_tila_disclosure, generate_tila_disclosure_with_frequency, TilaPaymentRow,
        };
        use crate::timing::{
            evaluate_payment_timing, AccrualStartConvention, TimingEvaluationInput,
        };
        use crate::verify::{try_dashboard_totals, FieldComparison, Loan, VerifiedLoan, VerifiedRow};

        // C3 (D-03): fee_ledger event period must be in 1..=term_months (no add_months overflow/wrap)
        for bad_period in [0u32, 13, i32::MAX as u32, u32::MAX] {
            let res = replay_fee_ledger(&FeeLedgerInput {
                version: "fee-ledger.v1".into(),
                loan_id: format!("FL-P-{}", bad_period),
                as_of: "2025-02-01".into(),
                contract: FeeLedgerContract {
                    start_date: "2025-01-01".into(),
                    principal_cents: 100_000,
                    annual_rate_bps: 1200,
                    term_months: 12,
                    waterfall: "INTEREST_FEES_PRINCIPAL".into(),
                    fee_rules: vec![],
                    annual_rate_pct: None,
                },
                events: vec![FeeLedgerEvent::Payment {
                    id: "P1".into(),
                    sequence: 1,
                    effective_date: "2025-02-01".into(),
                    period: bad_period,
                    amount_cents: 10_000,
                    channel: None,
                }],
            });
            assert_eq!(res["status"], "INVALID_INPUT", "period {} must fail closed", bad_period);
            assert_eq!(res["code"], "CONTRACT");
        }

        // C4b (D-10): retroactiveAudit must propagate clean-pass error instead of returning triggered=false/fullyRemediated=true
        // Main pass succeeds (principal 100k + capitalized fee 50k = 150k, interest_adjust -110k -> 40k, CASH_CHECK refund of 50k leaves principal at 40k);
        // reversing F1 in full triggers clean counterfactual pass without F1 where -110k exceeds 100k -> NEGATIVE_BALANCE.
        let clean_fail = replay_fee_ledger(&FeeLedgerInput {
            version: "fee-ledger.v1".into(),
            loan_id: "FL-CLEAN-FAIL".into(),
            as_of: "2025-03-01".into(),
            contract: FeeLedgerContract {
                start_date: "2025-01-01".into(),
                principal_cents: 100_000,
                annual_rate_bps: 1200,
                term_months: 12,
                waterfall: "INTEREST_FEES_PRINCIPAL".into(),
                fee_rules: vec![FeeRuleDefinition {
                    code: "CUSTOM:CAP".into(),
                    label: "Cap Fee".into(),
                    category: "OTHER".into(),
                    policy: "PERMIT".into(),
                    calculation: FeeCalculationRule {
                        mode: "FLAT_CENTS".into(),
                        flat_cents: Some(50_000),
                        rate_bps: None,
                        min_cents: None,
                        max_cents: None,
                        tiers: None,
                    },
                    grace_days: None,
                    max_occurrences_per_period: None,
                    max_occurrences_lifetime: None,
                    anti_pyramiding: None,
                    exempt_channels: None,
                    capitalizes_to_principal: true,
                    accrues_interest: false,
                    description: None,
                }],
                annual_rate_pct: None,
            },
            events: vec![
                FeeLedgerEvent::FeeAssess {
                    id: "F1".into(),
                    sequence: 1,
                    effective_date: "2025-01-15".into(),
                    period: 1,
                    fee_code: "CUSTOM:CAP".into(),
                    amount_cents: 50_000,
                    channel: None,
                    reason: None,
                },
                FeeLedgerEvent::InterestAdjust {
                    id: "IA1".into(),
                    sequence: 2,
                    effective_date: "2025-02-01".into(),
                    period: 1,
                    amount_cents: -110_000,
                    reference_fee_id: None,
                    reason: "Credit".into(),
                },
                FeeLedgerEvent::FeeRefund {
                    id: "R1".into(),
                    sequence: 3,
                    effective_date: "2025-02-15".into(),
                    period: 2,
                    fee_id: "F1".into(),
                    amount_cents: 50_000,
                    mode: "CASH_REFUND".into(),
                    reason: Some("Refund".into()),
                },
            ],
        });
        assert_eq!(clean_fail["status"], "RULE_VIOLATION");
        assert_eq!(clean_fail["code"], "NEGATIVE_BALANCE");

        // C6a & C6b (D-05, D-15b): non-ASCII timestamps and malformed +-500 offsets fail closed without panic
        for bad_ts in [
            "2025-07-03T12:00:00+€€",
            "2025-07-03T€0:00:00Z",
            "2025-07-03T12:00:00+-500",
            "2025-07-03T12:00:00++500",
            "2025-07-03T-1:00:00Z",
            "2025-07-03T12:00:00+05:99",
        ] {
            let timing_res = evaluate_payment_timing(&TimingEvaluationInput {
                origination_date: "2025-07-01".into(),
                period_end_date: "2025-08-01".into(),
                principal_cents: 100_000,
                annual_rate_bps: 1200,
                payment_amount_cents: 10_000,
                payment_captured_at: bad_ts.into(),
                ledger_tz_offset_minutes: Some(0),
                cutoff_hour: 17,
                cutoff_minute: 0,
                accrual_start: AccrualStartConvention::Day0InclusiveHalfOpen,
                custom_holidays: vec![],
                annual_rate_pct: None,
                convention: None,
                holiday_calendar: crate::timing::HolidayCalendar::default(),
            });
            assert!(timing_res.is_err(), "timestamp {} must return Err", bad_ts);
        }

        // Helper for servicing test fixtures
        let mk_loan = |id: &str, start_date: &str, snapshot_date: &str| ServicingLoanInput {
            id: id.into(),
            name: id.into(),
            description: "Boundary inventory test".into(),
            start_date: start_date.into(),
            snapshot_date: snapshot_date.into(),
            principal_cents: 100_000,
            annual_rate_bps: 1200,
            term_months: 12,
            term_extension_months: 0,
            origination_fee_cents: 0,
            billing_model: BillingModel::Amortized,
            allocation_strategy: AllocationStrategy::Fifo,
            convention: DayCountConvention::Thirty360,
            rounding_mode: RoundingMode::RoundHalfEven,
            custom_waterfall: vec![],
            rate_overrides: vec![],
            payment_overrides: vec![],
            balance_modifications: vec![],
            per_term_fees: vec![],
            deposits: vec![],
            payment_frequency: PaymentFrequency::Monthly,
            interest_only_periods: 0,
            balloon_payment_cents: None,
            rate_floor_bps: None,
            rate_cap_bps: None,
            skipped_periods: vec![],
            due_date_overrides: vec![],
            convert_excess_to_principal: false,
            pre_bill_days: 0,
            ..Default::default()
        };

        // C7 (D-06): year 9999 -> 10000 boundary fails closed cleanly across servicing, fixed_monthly, and dsi
        let y9999 = mk_loan("Y9999", "9999-12-01", "9999-12-15");
        assert!(evaluate_servicing_loan(&y9999).is_err());
        assert!(try_build_fixed_monthly_schedule(Ymd::new(9999, 12, 1).unwrap(), 100_000, 1200, 12).is_err());
        assert!(evaluate_dsi_three_view(&DsiReamortInput {
            start_date: "9999-12-01".into(),
            as_of_date: "9999-12-15".into(),
            principal_cents: 100_000,
            annual_rate_bps: 1200,
            term_months: 12,
            convention: DayCountConvention::Actual365,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: vec![],
            payments: vec![],
            annual_rate_pct: None,
        })
        .is_err());

        // pre_bill_days on 0000-01-01 clamps cleanly to period_start ("0000-01-01") with zero panic
        let mut y0000 = mk_loan("Y0000", "0000-01-01", "0000-01-05");
        y0000.pre_bill_days = 40;
        let y0000_rep = evaluate_servicing_loan(&y0000).expect("0000-01-01 with pre_bill_days clamps cleanly");
        assert_eq!(y0000_rep.bills[0].open_date, "0000-01-01");

        // C9 (D-15a): payoff accrued interest at snapshot honors rate_cap_bps / rate_floor_bps collar
        let mut collared = mk_loan("COLLAR", "2025-01-01", "2025-02-01");
        collared.principal_cents = 1_000_000;
        collared.annual_rate_bps = 2000;
        collared.rate_cap_bps = Some(1000);
        let col_rep = evaluate_servicing_loan(&collared).expect("collared loan succeeds");
        assert_eq!(col_rep.bills[0].annual_rate_bps, 1000);
        assert_eq!(col_rep.bills[0].scheduled_interest_cents, 8_333);
        assert_eq!(col_rep.summary.accrued_interest_to_snapshot_cents, 8_333);

        // C10a (D-08 + Issue #1): THIRTY_360_US NEVER falsely claims INV_CALENDAR_ADDITIVITY passed;
        // instead it verifies 30/360 (SIA) rules under INV_CALENDAR_ISDA_30U360 and certifies cleanly.
        let mut us30 = mk_loan("US30-NONADD", "2025-02-27", "2025-03-15");
        us30.convention = DayCountConvention::Thirty360Us;
        let us30_cert = certify_servicing_loan(&us30).expect("certify returns report");
        assert_eq!(us30_cert.status, "CERTIFIED");
        assert!(us30_cert.all_invariants_proved);
        assert!(us30_cert.invariants.iter().all(|i| i.id != "INV_CALENDAR_ADDITIVITY"));
        let cal_inv = us30_cert
            .invariants
            .iter()
            .find(|i| i.id == "INV_CALENDAR_ISDA_30U360")
            .unwrap();
        assert!(cal_inv.passed);

        // C10b (D-09): valid overpayment ($1,500 on $1,000 loan) passes INV_CASH_CONSERVATION & certifies
        let mut ovp_valid = mk_loan("OVP-CERT", "2025-01-01", "2025-02-05");
        ovp_valid.deposits = vec![ServicingDeposit {
            id: "D1".into(),
            effective_date: "2025-02-01".into(),
            clearing_date: None,
            amount_cents: 150_000,
            channel: "ACH".into(),
            active: true,
            is_adhoc_refund: false,
            refunds: vec![],
            note: "Valid overpayment".into(),
            ..Default::default()
        }];
        let ovp_cert = certify_servicing_loan(&ovp_valid).expect("valid overpayment certifies");
        assert_eq!(ovp_cert.status, "CERTIFIED");
        assert!(ovp_cert.all_invariants_proved);
        let cash_inv = ovp_cert
            .invariants
            .iter()
            .find(|i| i.id == "INV_CASH_CONSERVATION")
            .unwrap();
        assert!(cash_inv.passed);

        // C11a (D-12a): TILA solver fails closed when APR exceeds upper bracket instead of silently clamping at 76,800%
        let extreme_tila = generate_tila_disclosure(
            1,
            0,
            vec![TilaPaymentRow {
                payment_number: 1,
                payment_date: "2025-02-01".into(),
                payment_amount_cents: 101_000,
                principal_cents: 1,
                interest_cents: 100_999,
                fees_cents: 0,
                balance_cents: 0,
            }],
        );
        assert!(extreme_tila.is_err());

        // C11b (D-12b): Weekly 12% 52-period loan reports ~12% APR (not 2.7618%)
        let mut weekly = mk_loan("WEEKLY-TILA", "2025-01-01", "2025-01-15");
        weekly.principal_cents = 1_000_000;
        weekly.term_months = 52;
        weekly.payment_frequency = PaymentFrequency::Weekly;
        let wk_rep = evaluate_servicing_loan(&weekly).expect("weekly servicing loan succeeds");
        assert!(
            (wk_rep.tila.annual_percentage_rate_pct - 12.0).abs() < 0.25,
            "weekly 12% loan APR should be ~12%, got {}",
            wk_rep.tila.annual_percentage_rate_pct
        );

        // C11c (D-12c): negative cashflow payment_amount_cents fails closed
        let neg_tila = generate_tila_disclosure_with_frequency(
            100_000,
            0,
            vec![TilaPaymentRow {
                payment_number: 1,
                payment_date: "2025-02-01".into(),
                payment_amount_cents: -50_000,
                principal_cents: 0,
                interest_cents: 0,
                fees_cents: 0,
                balance_cents: 100_000,
            }],
            12.0,
        );
        assert!(neg_tila.is_err());

        // C13b (D-13b): try_dashboard_totals rejects short or non-ASCII dates without panicking
        for bad_date in ["2025", "2025-€€"] {
            let vl = VerifiedLoan {
                core_version: "twinpencils-core 0.2.0".into(),
                loan: Loan {
                    id: "BAD-DATE".into(),
                    loan_amount: 100.0,
                    annual_interest_rate: 0.12,
                    term: 12,
                    start_date: "2025-01-01".into(),
                    payments: vec![],
                    ..Default::default()
                },
                rows: vec![VerifiedRow {
                    id: "R1".into(),
                    date: bad_date.into(),
                    amount: 10.0,
                    comparisons: vec![],
                    changes: vec![],
                }],
                first_difference: None,
                seed: None,
                ending_balance: FieldComparison {
                    field: "balance".into(),
                    expected: 100.0,
                    reported: 100.0,
                    delta: 0.0,
                },
                ending_balance_delta: 0.0,
            };
            assert!(try_dashboard_totals(&[vl]).is_err());
        }

        // C14 (D-16): checked date/rounding/BigUint boundaries fail closed even with overflow-checks=false
        assert_eq!(Ymd::try_from_epoch_days(i64::MAX), None);
        assert_eq!(Ymd::try_from_epoch_days(i64::MIN), None);
        // 2025-01-01 + i32::MAX months computes exact positive year 178,958,995 (never wraps to -178,954,946)
        assert_eq!(
            Ymd::new(2025, 1, 1).unwrap().try_add_months(i32::MAX, None),
            Some(Ymd { year: 178_958_995, month: 8, day: 1 })
        );
        // Overflowing i32 year bounds fails closed (None / panic) instead of wrapping
        assert_eq!(Ymd::new(i32::MAX, 12, 1).unwrap().try_add_months(1, None), None);
        assert_eq!(Ymd::new(i32::MIN, 1, 1).unwrap().try_add_months(-1, None), None);
        assert!(std::panic::catch_unwind(|| Ymd::from_epoch_days(i64::MAX)).is_err());
        assert!(std::panic::catch_unwind(|| Ymd::new(i32::MAX, 12, 1).unwrap().add_months(1, None)).is_err());
        let _ = Ymd::new(i32::MAX, 12, 31).unwrap().is_us_federal_holiday();
        assert_eq!(round_rational(i128::MIN, 1, RoundingMode::RoundHalfEven), i128::MIN);
        assert!(std::panic::catch_unwind(|| BigUint::from_u64(1).sub(&BigUint::from_u64(2))).is_err());
    }

    #[test]
    fn v6_audit_regressions_and_d17b_micro_cent_vectors() {
        use crate::calendar::calculate_payoff_quote;
        use crate::dsi::{evaluate_dsi_three_view, DsiRateSegment, DsiReamortInput, DsiReceipt};
        use crate::fee_ledger::{replay_fee_ledger, FeeLedgerContract, FeeLedgerInput};
        use crate::formal_proofs::certify_servicing_loan;
        use crate::servicing::{AllocationStrategy, BillingModel, PaymentFrequency, ServicingLoanInput};
        use crate::tila::{generate_tila_disclosure_with_frequency, TilaPaymentRow};
        use crate::MAX_MONETARY_CENTS;

        let mk_loan = |id: &str, start_date: &str, conv: DayCountConvention| ServicingLoanInput {
            id: id.into(),
            name: id.into(),
            description: "v6 audit regression".into(),
            start_date: start_date.into(),
            snapshot_date: start_date.into(),
            principal_cents: 100_000,
            annual_rate_bps: 1200,
            term_months: 12,
            term_extension_months: 0,
            origination_fee_cents: 0,
            billing_model: BillingModel::Amortized,
            allocation_strategy: AllocationStrategy::Fifo,
            convention: conv,
            rounding_mode: RoundingMode::RoundHalfEven,
            custom_waterfall: vec![],
            rate_overrides: vec![],
            payment_overrides: vec![],
            balance_modifications: vec![],
            per_term_fees: vec![],
            deposits: vec![],
            payment_frequency: PaymentFrequency::Monthly,
            interest_only_periods: 0,
            balloon_payment_cents: None,
            rate_floor_bps: None,
            rate_cap_bps: None,
            skipped_periods: vec![],
            due_date_overrides: vec![],
            convert_excess_to_principal: false,
            pre_bill_days: 0,
            ..Default::default()
        };

        // V6-R2 + Issue #1: THIRTY_360_US must NEVER falsely report INV_CALENDAR_ADDITIVITY passed;
        // valid THIRTY_360_US loans verify under INV_CALENDAR_ISDA_30U360 while check_calendar_additivity
        // still reports is_additive == false.
        for start in ["2025-01-01", "2025-01-30", "2025-02-27", "2024-06-15"] {
            let cert = certify_servicing_loan(&mk_loan("US30-ISDA", start, DayCountConvention::Thirty360Us))
                .expect("certify returns structured report");
            assert_eq!(cert.status, "CERTIFIED", "THIRTY_360_US starting {} should certify under 30/360 (SIA)", start);
            assert!(cert.all_invariants_proved);
            assert!(cert.invariants.iter().all(|i| i.id != "INV_CALENDAR_ADDITIVITY"));
            let cal = cert.invariants.iter().find(|i| i.id == "INV_CALENDAR_ISDA_30U360").unwrap();
            assert!(cal.passed);
        }

        // Genuinely additive conventions (including cross-year leap-split ActualActual and ThirtyActual) certify cleanly
        for conv in [
            DayCountConvention::ActualActual,
            DayCountConvention::Actual360,
            DayCountConvention::Actual365,
            DayCountConvention::Thirty360,
            DayCountConvention::ThirtyActual,
        ] {
            for start in ["2025-01-01", "2024-12-20"] {
                let cert = certify_servicing_loan(&mk_loan("ADD-OK", start, conv))
                    .expect("additive convention certifies");
                assert_eq!(cert.status, "CERTIFIED", "{:?} starting {} must certify", conv, start);
                assert!(cert.all_invariants_proved);
            }
        }

        // D-17b Vector 1: $100,000 @ 12% in leap year 2024 (ACTUAL_ACTUAL, no rate change)
        // Exact math: 10_000_000 * 1200 * 1_000_000 / (10_000 * 366) = 3_278_688_524.59016... -> 3_278_688_525 (half-even)
        let dsi_leap = evaluate_dsi_three_view(&DsiReamortInput {
            start_date: "2024-01-01".into(),
            as_of_date: "2024-01-10".into(),
            principal_cents: 10_000_000,
            annual_rate_bps: 1200,
            term_months: 12,
            convention: DayCountConvention::ActualActual,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: vec![],
            payments: vec![],
            annual_rate_pct: None,
        })
        .expect("DSI leap vector succeeds");
        let payoff_leap = calculate_payoff_quote(
            10_000_000,
            1200,
            "2024-01-01",
            "2024-02-01",
            DayCountConvention::ActualActual,
            RoundingMode::RoundHalfEven,
            0,
        )
        .unwrap();
        assert_eq!(payoff_leap.per_diem_micro_cents, 3_278_688_525);
        assert_eq!(dsi_leap.rows[0].re_amortized_per_diem_micro_cents, 3_278_688_525);
        assert_eq!(
            dsi_leap.rows[0].re_amortized_per_diem_micro_cents,
            payoff_leap.per_diem_micro_cents
        );

        // D-17b Vector 2: Mid-period rate change (12% -> 24% on 2024-01-15) in leap year 2024
        // Row 0 active rate at 2024-02-01 is 2400 bps -> 10_000_000 * 2400 * 1e6 / 3_660_000 = 6_557_377_049.18... -> 6_557_377_049
        let dsi_rc = evaluate_dsi_three_view(&DsiReamortInput {
            start_date: "2024-01-01".into(),
            as_of_date: "2024-01-10".into(),
            principal_cents: 10_000_000,
            annual_rate_bps: 1200,
            annual_rate_pct: None,
            term_months: 12,
            convention: DayCountConvention::ActualActual,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: vec![DsiRateSegment {
                effective_date: "2024-01-15".into(),
                annual_rate_bps: 2400,
                ..Default::default()
            }],
            payments: vec![],
        })
        .expect("DSI rate-change vector succeeds");
        assert_eq!(dsi_rc.rows[0].re_amortized_per_diem_micro_cents, 6_557_377_049);
        let row2 = &dsi_rc.rows[2];
        let payoff_row2 = calculate_payoff_quote(
            row2.re_amortized_start_balance_cents,
            2400,
            &row2.period_start,
            &row2.due_date,
            DayCountConvention::ActualActual,
            RoundingMode::RoundHalfEven,
            0,
        )
        .unwrap();
        assert_eq!(row2.re_amortized_per_diem_micro_cents, payoff_row2.per_diem_micro_cents);

        // D-17b Vector 3: PAID row paid before rate change (2024-01-10 @ 1200 bps) vs CURRENT row after (2400 bps)
        let dsi_paid_rc = evaluate_dsi_three_view(&DsiReamortInput {
            start_date: "2024-01-01".into(),
            as_of_date: "2024-02-05".into(),
            principal_cents: 10_000_000,
            annual_rate_bps: 1200,
            annual_rate_pct: None,
            term_months: 12,
            convention: DayCountConvention::ActualActual,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: vec![DsiRateSegment {
                effective_date: "2024-01-15".into(),
                annual_rate_bps: 2400,
                ..Default::default()
            }],
            payments: vec![DsiReceipt {
                id: "P1".into(),
                date: "2024-01-10".into(),
                amount_cents: 900_000,
                ..Default::default()
            }],
        })
        .expect("DSI paid-before-rate-change vector succeeds");
        assert_eq!(dsi_paid_rc.rows[0].term_status, "PAID");
        assert_eq!(dsi_paid_rc.rows[0].re_amortized_per_diem_micro_cents, 3_278_688_525);
        let r1 = &dsi_paid_rc.rows[1];
        let payoff_r1 = calculate_payoff_quote(
            r1.re_amortized_start_balance_cents,
            2400,
            &r1.period_start,
            &r1.due_date,
            DayCountConvention::ActualActual,
            RoundingMode::RoundHalfEven,
            0,
        )
        .unwrap();
        assert_eq!(r1.re_amortized_per_diem_micro_cents, payoff_r1.per_diem_micro_cents);

        // D-17b Vector 4: Exact half-even rounding ties (2.5 -> 2, 7.5 -> 8, never truncating 7.5 to 7)
        let tie_down = evaluate_dsi_three_view(&DsiReamortInput {
            start_date: "2025-01-01".into(),
            as_of_date: "2025-01-10".into(),
            principal_cents: 9,
            annual_rate_bps: 1,
            term_months: 1,
            convention: DayCountConvention::Actual360,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: vec![],
            payments: vec![],
            annual_rate_pct: None,
        })
        .unwrap();
        assert_eq!(tie_down.rows[0].re_amortized_per_diem_micro_cents, 2);

        let tie_up = evaluate_dsi_three_view(&DsiReamortInput {
            start_date: "2025-01-01".into(),
            as_of_date: "2025-01-10".into(),
            principal_cents: 27,
            annual_rate_bps: 1,
            term_months: 1,
            convention: DayCountConvention::Actual360,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: vec![],
            payments: vec![],
            annual_rate_pct: None,
        })
        .unwrap();
        assert_eq!(tie_up.rows[0].re_amortized_per_diem_micro_cents, 8);

        // D-17b Vector 5: Leap-to-common transition (2024-11-01 -> 2025-03-01, ACTUAL_ACTUAL)
        let cross_yr = evaluate_dsi_three_view(&DsiReamortInput {
            start_date: "2024-11-01".into(),
            as_of_date: "2024-11-10".into(),
            principal_cents: 10_000_000,
            annual_rate_bps: 1200,
            term_months: 4,
            convention: DayCountConvention::ActualActual,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: vec![],
            payments: vec![],
            annual_rate_pct: None,
        })
        .unwrap();
        // Row 0 due 2024-12-01 uses 366-day leap basis; Row 1 due 2025-01-01 uses 365-day common basis
        assert_eq!(cross_yr.rows[0].re_amortized_per_diem_micro_cents, 3_278_688_525);
        let row1_payoff = calculate_payoff_quote(
            cross_yr.rows[1].re_amortized_start_balance_cents,
            1200,
            &cross_yr.rows[1].period_start,
            &cross_yr.rows[1].due_date,
            DayCountConvention::ActualActual,
            RoundingMode::RoundHalfEven,
            0,
        )
        .unwrap();
        assert_eq!(cross_yr.rows[1].re_amortized_per_diem_micro_cents, row1_payoff.per_diem_micro_cents);

        // D-17b Vector 6: $1T boundary at 100,000 bps (1000%) fits cleanly in i64 without overflow
        let max_dsi = evaluate_dsi_three_view(&DsiReamortInput {
            start_date: "2025-01-01".into(),
            as_of_date: "2025-01-10".into(),
            principal_cents: MAX_MONETARY_CENTS,
            annual_rate_bps: 100_000,
            term_months: 1,
            convention: DayCountConvention::Actual360,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: vec![],
            payments: vec![],
            annual_rate_pct: None,
        })
        .unwrap();
        assert_eq!(max_dsi.rows[0].re_amortized_per_diem_micro_cents, 2_777_777_777_777_777_778);

        // V6-R6: generate_tila_disclosure_with_frequency rejects extreme/non-finite periods_per_year
        let one_row = vec![TilaPaymentRow {
            payment_number: 1,
            payment_date: "2025-02-01".into(),
            payment_amount_cents: 105_000,
            principal_cents: 100_000,
            interest_cents: 5_000,
            fees_cents: 0,
            balance_cents: 0,
        }];
        for bad_freq in [0.0, -12.0, 366.1, 1e15, 1e308, f64::INFINITY, f64::NAN] {
            assert!(
                generate_tila_disclosure_with_frequency(100_000, 0, one_row.clone(), bad_freq).is_err(),
                "periods_per_year={} must fail closed",
                bad_freq
            );
        }
        let daily_tila = generate_tila_disclosure_with_frequency(100_000, 0, one_row, 365.0)
            .expect("365.0 daily frequency within (0, 366] must succeed");
        assert!(daily_tila.annual_percentage_rate_pct.is_finite());

        // V6-R7: Ymd::try_months_between / months_between never wrap to -12 under overflow-checks=false
        let min_d = Ymd::new(i32::MIN, 1, 1).unwrap();
        let max_d = Ymd::new(i32::MAX, 1, 1).unwrap();
        assert_eq!(min_d.try_months_between(max_d), None);
        assert_eq!(max_d.try_months_between(min_d), None);
        assert!(std::panic::catch_unwind(|| min_d.months_between(max_d)).is_err());
        assert_eq!(Ymd::new(2025, 1, 31).unwrap().try_months_between(Ymd::new(2025, 2, 28).unwrap()), Some(1));

        // V6-R8: fee_ledger enforces 0000..=9999 maturity bound (never emits "10000-01-01")
        let fl_9999 = replay_fee_ledger(&FeeLedgerInput {
            version: "fee-ledger.v1".into(),
            loan_id: "FL-9999".into(),
            as_of: "9999-12-31".into(),
            contract: FeeLedgerContract {
                start_date: "9999-11-01".into(),
                principal_cents: 100_000,
                annual_rate_bps: 1200,
                term_months: 12,
                waterfall: "INTEREST_FEES_PRINCIPAL".into(),
                fee_rules: vec![],
                annual_rate_pct: None,
            },
            events: vec![],
        });
        assert_eq!(fl_9999["status"], "INVALID_INPUT");
        assert_eq!(fl_9999["code"], "CONTRACT");
    }

    #[test]
    fn issue_1_servicing_payoff_cert_tila_and_validation() {
        use crate::dsi::{replay_dsi_loan, DsiInput, DsiRateSegment, DsiReceipt};
        use crate::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
        use crate::servicing::{
            evaluate_servicing_loan, AllocationStrategy, BillingModel, PaymentFrequency,
            ServicingDeposit, ServicingDueDateOverride, ServicingLoanInput, ServicingRateOverride,
        };

        let mk_repro = |snapshot: &str, model: BillingModel, deposits: Vec<ServicingDeposit>| ServicingLoanInput {
            id: "ISSUE-1".into(),
            name: "Issue #1 Repro".into(),
            description: "Synthetic repro from GitHub Issue #1".into(),
            start_date: "2025-01-01".into(),
            snapshot_date: snapshot.into(),
            principal_cents: 1_000_000,
            annual_rate_bps: 1200,
            term_months: 36,
            term_extension_months: 0,
            origination_fee_cents: 0,
            billing_model: model,
            allocation_strategy: AllocationStrategy::Fifo,
            convention: DayCountConvention::Actual365,
            rounding_mode: RoundingMode::RoundHalfEven,
            custom_waterfall: vec![],
            rate_overrides: vec![],
            payment_overrides: vec![],
            balance_modifications: vec![],
            per_term_fees: vec![],
            deposits,
            payment_frequency: PaymentFrequency::Monthly,
            interest_only_periods: 0,
            balloon_payment_cents: None,
            rate_floor_bps: None,
            rate_cap_bps: None,
            skipped_periods: vec![],
            due_date_overrides: vec![],
            convert_excess_to_principal: false,
            pre_bill_days: 0,
            ..Default::default()
        };

        let mk_dep = |id: &str, date: &str, amount_cents: i64| ServicingDeposit {
            id: id.into(),
            effective_date: date.into(),
            clearing_date: None,
            amount_cents,
            channel: "ACH".into(),
            active: true,
            is_adhoc_refund: false,
            refunds: vec![],
            note: String::new(),
            ..Default::default()
        };

        // 1a. DSI repro #1: No deposits -> $10,595.07; $1.00 on 2025-06-30 -> $10,594.07 (exact match with replay_dsi_loan)
        let dsi_none = mk_repro("2025-07-01", BillingModel::DailySimpleInterest, vec![]);
        let r_none = evaluate_servicing_loan(&dsi_none).unwrap();
        assert_eq!(r_none.summary.payoff_quote_cents, 1_059_507);
        assert_eq!(certify_servicing_loan(&dsi_none).unwrap().status, "CERTIFIED");

        let dsi_dollar = mk_repro(
            "2025-07-01",
            BillingModel::DailySimpleInterest,
            vec![mk_dep("D1", "2025-06-30", 100)],
        );
        let r_dollar = evaluate_servicing_loan(&dsi_dollar).unwrap();
        let oracle_dollar = replay_dsi_loan(&DsiInput {
            start_date: "2025-01-01".into(),
            principal_cents: 1_000_000,
            annual_rate_bps: 1200,
            convention: DayCountConvention::Actual365,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: vec![],
            payments: vec![DsiReceipt {
                id: "D1".into(),
                date: "2025-06-30".into(),
                amount_cents: 100,
                ..Default::default()
            }],
            as_of: Some("2025-07-01".into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(r_dollar.summary.payoff_quote_cents, 1_059_407);
        assert_eq!(r_dollar.summary.payoff_quote_cents, oracle_dollar.payoff_as_of_cents);
        assert_eq!(r_dollar.summary.remaining_principal_cents, oracle_dollar.ending_principal_cents);
        assert_eq!(r_dollar.summary.accrued_interest_to_snapshot_cents, oracle_dollar.ending_unpaid_interest_cents);
        assert_eq!(certify_servicing_loan(&dsi_dollar).unwrap().status, "CERTIFIED");

        // 1b. DSI repro #2: Early payment $332.14 on 2025-01-10, snapshot 2025-01-11 -> $9,700.64 (NOT $9,772.99)
        let dsi_early = mk_repro(
            "2025-01-11",
            BillingModel::DailySimpleInterest,
            vec![mk_dep("D1", "2025-01-10", 33_214)],
        );
        let r_early = evaluate_servicing_loan(&dsi_early).unwrap();
        assert_eq!(r_early.summary.payoff_quote_cents, 970_064);
        assert_eq!(certify_servicing_loan(&dsi_early).unwrap().status, "CERTIFIED");

        // 1c. AMORTIZED repro: $1.00 deposit on 2025-06-30 lowers payoff by EXACTLY $1.00 (never drops unpaid billed interest)
        let amort_none = mk_repro("2025-07-01", BillingModel::Amortized, vec![]);
        let amort_dollar = mk_repro(
            "2025-07-01",
            BillingModel::Amortized,
            vec![mk_dep("D1", "2025-06-30", 100)],
        );
        let ra_none = evaluate_servicing_loan(&amort_none).unwrap();
        let ra_dollar = evaluate_servicing_loan(&amort_dollar).unwrap();
        assert_eq!(ra_none.summary.payoff_quote_cents - ra_dollar.summary.payoff_quote_cents, 100);
        assert_eq!(certify_servicing_loan(&amort_none).unwrap().status, "CERTIFIED");
        assert_eq!(certify_servicing_loan(&amort_dollar).unwrap().status, "CERTIFIED");

        // 2. Proof Certificate Verification Integrity: tampered report reproducing the old v0.1.0 bug ($10,003.29)
        //    MUST be caught and rejected as INVARIANT_FAILED on INV_PAYOFF_CONSERVATION!
        let mut tampered = r_dollar.clone();
        tampered.summary.accrued_interest_to_snapshot_cents = 329;
        tampered.summary.payoff_quote_cents = 1_000_329;
        let bad_cert = verify_servicing_report_invariants(&dsi_dollar, &tampered).unwrap();
        assert_eq!(bad_cert.status, "INVARIANT_FAILED");
        assert!(!bad_cert.all_invariants_proved);
        let payoff_chk = bad_cert
            .invariants
            .iter()
            .find(|i| i.id == "INV_PAYOFF_CONSERVATION")
            .unwrap();
        assert!(!payoff_chk.passed);

        // Even a 1-cent payoff drift is caught
        let mut off_by_one = r_dollar.clone();
        off_by_one.summary.payoff_quote_cents -= 1;
        let bad_cert_1c = verify_servicing_report_invariants(&dsi_dollar, &off_by_one).unwrap();
        assert_eq!(bad_cert_1c.status, "INVARIANT_FAILED");
        assert!(!bad_cert_1c
            .invariants
            .iter()
            .find(|i| i.id == "INV_PAYOFF_CONSERVATION")
            .unwrap()
            .passed);

        // 3. Randomized 250-loan DSI vs replay_dsi_loan oracle parity & certification across all 6 conventions & 12 roundings
        let mut seed: u64 = 0x5A1E_CA1C_2026_0001;
        let mut next_u64 = || -> u64 {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            seed
        };
        for case_idx in 0..250usize {
            let principal = 50_000 + ((next_u64() % 5_000_000) as i64);
            let bps = (next_u64() % 2_800) as i64;
            let term = 6 + ((next_u64() % 55) as u32);
            let conv = DayCountConvention::ALL[case_idx % DayCountConvention::ALL.len()];
            let rmode = RoundingMode::ALL[case_idx % RoundingMode::ALL.len()];
            let start_y = 2023 + ((next_u64() % 3) as i32);
            let start_m = 1 + ((next_u64() % 12) as u8);
            let start_d = 1 + ((next_u64() % 28) as u8);
            let start = Ymd::new(start_y, start_m, start_d).unwrap();

            let dep_count = (next_u64() % 6) as usize;
            let mut offset = 0i64;
            let mut deposits = Vec::with_capacity(dep_count);
            let mut dsi_payments = Vec::with_capacity(dep_count);
            for di in 0..dep_count {
                offset += (next_u64() % 90) as i64;
                let d_date = start.add_days(offset);
                let amt = match di % 3 {
                    0 => 100 + ((next_u64() % 2_000) as i64),     // tiny partial (shortfall carry!)
                    1 => 10_000 + ((next_u64() % 80_000) as i64), // typical payment
                    _ => 50_000 + ((next_u64() % (principal as u64 / 2 + 1)) as i64), // large curtailment / payoff
                };
                deposits.push(mk_dep(&format!("D{}", di + 1), &d_date.to_iso(), amt));
                dsi_payments.push(DsiReceipt {
                    id: format!("D{}", di + 1),
                    date: d_date.to_iso(),
                    amount_cents: amt,
                    ..Default::default()
                });
            }
            let snap_offset = offset + ((next_u64() % 60) as i64);
            let snapshot = start.add_days(snap_offset);

            let mut rate_overrides = Vec::new();
            let mut dsi_rates = Vec::new();
            if case_idx % 4 == 0 {
                let rc_date = start.add_days(15 + ((next_u64() % 120) as i64));
                let rc_bps = (next_u64() % 2_500) as i64;
                rate_overrides.push(ServicingRateOverride {
                    effective_date: rc_date.to_iso(),
                    annual_rate_bps: rc_bps,
                    label: "Step".into(),
                    ..Default::default()
                });
                dsi_rates.push(DsiRateSegment {
                    effective_date: rc_date.to_iso(),
                    annual_rate_bps: rc_bps,
                    ..Default::default()
                });
            }

            let loan = ServicingLoanInput {
                id: format!("RAND-DSI-{}", case_idx),
                name: "Rand DSI".into(),
                description: String::new(),
                start_date: start.to_iso(),
                snapshot_date: snapshot.to_iso(),
                principal_cents: principal,
                annual_rate_bps: bps,
                term_months: term,
                term_extension_months: 0,
                origination_fee_cents: 0,
                billing_model: BillingModel::DailySimpleInterest,
                allocation_strategy: AllocationStrategy::Fifo,
                convention: conv,
                rounding_mode: rmode,
                custom_waterfall: vec![],
                rate_overrides,
                payment_overrides: vec![],
                balance_modifications: vec![],
                per_term_fees: vec![],
                deposits,
                payment_frequency: PaymentFrequency::Monthly,
                interest_only_periods: 0,
                balloon_payment_cents: None,
                rate_floor_bps: None,
                rate_cap_bps: None,
                skipped_periods: vec![],
                due_date_overrides: vec![],
                convert_excess_to_principal: false,
                pre_bill_days: 0,
                ..Default::default()
            };

            let rep = evaluate_servicing_loan(&loan).expect("random DSI loan evaluates");
            let oracle = replay_dsi_loan(&DsiInput {
                start_date: start.to_iso(),
                principal_cents: principal,
                annual_rate_bps: bps,
                convention: conv,
                rounding_mode: rmode,
                rate_changes: dsi_rates,
                payments: dsi_payments,
                as_of: Some(snapshot.to_iso()),
                ..Default::default()
            })
            .expect("oracle replay_dsi_loan evaluates");

            assert_eq!(rep.summary.payoff_quote_cents, oracle.payoff_as_of_cents, "case {}", case_idx);
            assert_eq!(rep.summary.remaining_principal_cents, oracle.ending_principal_cents, "case {}", case_idx);
            assert_eq!(rep.summary.accrued_interest_to_snapshot_cents, oracle.ending_unpaid_interest_cents, "case {}", case_idx);
            assert_eq!(rep.summary.total_paid_interest_cents, oracle.total_paid_interest_cents, "case {}", case_idx);
            assert_eq!(rep.summary.total_paid_principal_cents, oracle.total_paid_principal_cents, "case {}", case_idx);

            let cert = certify_servicing_loan(&loan).expect("random DSI loan certifies");
            assert_eq!(cert.status, "CERTIFIED", "case {} ({:?}) failed cert: {:?}", case_idx, conv, cert.invariants);
            assert!(cert.all_invariants_proved);
        }

        // 4. Typos rejected loudly (never silently ignored!)
        // 4a. Unknown JSON field (`rateOverides`) rejected via deny_unknown_fields
        let bad_field_json = r#"{
            "id":"T1","name":"T1","startDate":"2025-01-01","snapshotDate":"2025-02-01",
            "principalCents":100000,"annualRateBps":1200,"termMonths":12,
            "billingModel":"AMORTIZED","allocationStrategy":"FIFO",
            "convention":"THIRTY_360","roundingMode":"ROUND_HALF_EVEN",
            "rateOverides":[{"effectiveDate":"2025-02-01","annualRateBps":600}]
        }"#;
        assert!(serde_json::from_str::<ServicingLoanInput>(bad_field_json).is_err());

        // 4b. Typo in customWaterfall (`INTERST`) fails closed
        let mut bad_wf = mk_repro("2025-02-01", BillingModel::Amortized, vec![]);
        bad_wf.allocation_strategy = AllocationStrategy::CustomOrder;
        bad_wf.custom_waterfall = vec!["INTERST".into(), "PRINCIPAL".into(), "FEES".into()];
        assert!(evaluate_servicing_loan(&bad_wf).is_err());

        // 5. Regulation Z Appendix J Dated APR: $10k @ 12%, 36m, $500 fee, THIRTY_360
        //    Regular first due 2025-02-01 -> 15.6052%; odd +15d first due 2025-02-16 -> 15.5986% (moves DOWN, not up!)
        let mut apr_reg = mk_repro("2025-01-01", BillingModel::Amortized, vec![]);
        apr_reg.convention = DayCountConvention::Thirty360;
        apr_reg.origination_fee_cents = 50_000;
        let rep_apr_reg = evaluate_servicing_loan(&apr_reg).unwrap();
        assert_eq!(rep_apr_reg.tila.annual_percentage_rate_pct, 15.6052);

        let mut apr_long1 = apr_reg.clone();
        apr_long1.due_date_overrides = vec![ServicingDueDateOverride {
            period: 1,
            due_date: "2025-02-16".into(),
            reason: "Odd +15 day first period".into(),
        }];
        let rep_apr_long1 = evaluate_servicing_loan(&apr_long1).unwrap();
        // #82: Real-date level-payment solver also runs for THIRTY_360 odd first periods (15.5994% vs 15.6052% regular)
        assert_eq!(rep_apr_long1.tila.annual_percentage_rate_pct, 15.5994);
        assert!(rep_apr_long1.tila.annual_percentage_rate_pct < rep_apr_reg.tila.annual_percentage_rate_pct);

        // Feb-EOM anchor edge case: 2025-01-01 -> 2025-02-28 (1m + 27d = 1.9m, NOT 2.0m!) vs 2025-01-31 -> 2025-02-28 (exact 1.0m)
        let mut apr_feb28_from_jan1 = apr_reg.clone();
        apr_feb28_from_jan1.due_date_overrides = vec![ServicingDueDateOverride {
            period: 1,
            due_date: "2025-02-28".into(),
            reason: "58-day first period".into(),
        }];
        let rep_feb28 = evaluate_servicing_loan(&apr_feb28_from_jan1).unwrap();
        assert!(rep_feb28.tila.annual_percentage_rate_pct < rep_apr_long1.tila.annual_percentage_rate_pct);
    }

    #[test]
    fn issues_2_to_9_regressions_and_mutation_killers() {
        use crate::calendar::interest_cents_for_interval;
        use crate::dsi::{evaluate_dsi_three_view, replay_dsi_loan, DsiInput, DsiReamortInput, DsiReceipt};
        use crate::fee_ledger::{
            replay_fee_ledger, FeeCalculationRule, FeeLedgerContract, FeeLedgerEvent, FeeLedgerInput,
            FeeRuleDefinition,
        };
        use crate::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
        use crate::servicing::{
            evaluate_servicing_loan, AllocationStrategy, BillingModel, PaymentFrequency,
            ServicingBalanceMod, ServicingDeposit, ServicingFeeItem, ServicingLoanInput,
            ServicingRateOverride, ServicingRefund,
        };
        use crate::tila::{generate_tila_disclosure_dated, TilaPaymentRow};
        use crate::timing::{
            evaluate_payment_timing, infer_payment_timing_rule, AccrualStartConvention,
            EffectiveDateRule, TimingEvaluationInput,
        };
        use crate::verify::{verify_loan, Loan, LoanCase, LoanPayment, Posting};

        let mk_loan = |model: BillingModel, snapshot: &str| ServicingLoanInput {
            id: "ISS2-9".into(),
            name: "Regression Loan".into(),
            description: String::new(),
            start_date: "2025-01-01".into(),
            snapshot_date: snapshot.into(),
            principal_cents: 1_000_000,
            annual_rate_bps: 1200,
            term_months: 36,
            term_extension_months: 0,
            origination_fee_cents: 0,
            billing_model: model,
            allocation_strategy: AllocationStrategy::Fifo,
            convention: DayCountConvention::Actual365,
            rounding_mode: RoundingMode::RoundHalfEven,
            custom_waterfall: vec![],
            rate_overrides: vec![],
            payment_overrides: vec![],
            balance_modifications: vec![],
            per_term_fees: vec![],
            deposits: vec![],
            payment_frequency: PaymentFrequency::Monthly,
            interest_only_periods: 0,
            balloon_payment_cents: None,
            rate_floor_bps: None,
            rate_cap_bps: None,
            skipped_periods: vec![],
            due_date_overrides: vec![],
            convert_excess_to_principal: false,
            pre_bill_days: 0,
            ..Default::default()
        };
        let mk_dep = |id: &str, date: &str, amt: i64| ServicingDeposit {
            id: id.into(),
            effective_date: date.into(),
            clearing_date: None,
            amount_cents: amt,
            channel: "ACH".into(),
            active: true,
            is_adhoc_refund: false,
            refunds: vec![],
            note: String::new(),
            ..Default::default()
        };

        // --- Issue #1 returned payment (BACKDATED_REVERSAL / returnedDate) vs #147 forward CashRefund ---
        let mut ret_loan = mk_loan(BillingModel::DailySimpleInterest, "2025-02-10");
        let ret_none = evaluate_servicing_loan(&ret_loan).unwrap().summary.payoff_quote_cents;
        let mut dep_ret = mk_dep("D1", "2025-02-01", 33_214);
        dep_ret.refunds.push(ServicingRefund {
            id: "RF1".into(),
            effective_date: "2025-02-06".into(),
            amount_cents: 33_214,
            reason: "NSF return".into(),
            mode: crate::servicing::RefundMode::BackdatedReversal,
            ..Default::default()
        });
        ret_loan.deposits.push(dep_ret);
        let ret_after = evaluate_servicing_loan(&ret_loan).unwrap().summary.payoff_quote_cents;
        assert_eq!(ret_none, 1_013_151);
        assert_eq!(ret_after, ret_none);

        // (a) returnedDate matches BackdatedReversal
        let mut ret_bounced = mk_loan(BillingModel::DailySimpleInterest, "2025-02-10");
        let mut dep_bounced = mk_dep("D1", "2025-02-01", 33_214);
        dep_bounced.returned_date = Some("2025-02-06".into());
        ret_bounced.deposits.push(dep_bounced);
        assert_eq!(evaluate_servicing_loan(&ret_bounced).unwrap().summary.payoff_quote_cents, ret_none);

        // (b) Default CashRefund (#147) charges 0 interest for the days the lender held the money (02-01..02-06)
        let mut ret_cash = mk_loan(BillingModel::DailySimpleInterest, "2025-02-10");
        let mut dep_cash = mk_dep("D1", "2025-02-01", 33_214);
        dep_cash.refunds.push(ServicingRefund {
            id: "RF1".into(),
            effective_date: "2025-02-06".into(),
            amount_cents: 33_214,
            reason: "Customer refund".into(),
            ..Default::default()
        });
        ret_cash.deposits.push(dep_cash);
        let ret_cash_po = evaluate_servicing_loan(&ret_cash).unwrap().summary.payoff_quote_cents;
        assert!(ret_cash_po < ret_none, "expected CashRefund {} < BackdatedReversal {}", ret_cash_po, ret_none);

        // --- Issue #2: mid-period rate/principal splits & Amortized future cut isolation ---
        let mut mid_rate = mk_loan(BillingModel::DailySimpleInterest, "2025-07-01");
        mid_rate.rate_overrides.push(ServicingRateOverride {
            effective_date: "2025-01-15".into(),
            annual_rate_bps: 600,
            label: "Mid-month drop".into(),
            ..Default::default()
        });
        let mid_rep = evaluate_servicing_loan(&mid_rate).unwrap();
        assert_eq!(mid_rep.bills[0].scheduled_interest_cents, 7_398);

        let mut rate_zero = mk_loan(BillingModel::DailySimpleInterest, "2025-07-01");
        rate_zero.rate_overrides.push(ServicingRateOverride {
            effective_date: "2025-06-30".into(),
            annual_rate_bps: 0,
            label: "0% step".into(),
            ..Default::default()
        });
        assert_eq!(evaluate_servicing_loan(&rate_zero).unwrap().summary.payoff_quote_cents, 1_059_178);

        let mut prin_cut = mk_loan(BillingModel::DailySimpleInterest, "2025-07-01");
        prin_cut.balance_modifications.push(ServicingBalanceMod {
            id: "M1".into(),
            effective_date: "2025-06-30".into(),
            amount_cents: -500_000,
            reason: "Cut".into(),
            ..Default::default()
        });
        assert_eq!(evaluate_servicing_loan(&prin_cut).unwrap().summary.payoff_quote_cents, 559_342);

        let mut prepay = mk_loan(BillingModel::DailySimpleInterest, "2025-01-11");
        prepay.deposits.push(mk_dep("D1", "2025-01-10", 500_000));
        assert_eq!(evaluate_servicing_loan(&prepay).unwrap().summary.payoff_quote_cents, 503_124);

        // Future balance cut after snapshotDate must NOT affect snapshot in EITHER DSI or AMORTIZED
        for model in [BillingModel::DailySimpleInterest, BillingModel::Amortized] {
            let mut base_snap = mk_loan(model, "2025-03-15");
            base_snap.deposits.push(mk_dep("D1", "2025-02-01", 33_214));
            let mut with_future = base_snap.clone();
            with_future.balance_modifications.push(ServicingBalanceMod {
                id: "M-FUT".into(),
                effective_date: "2025-09-10".into(),
                amount_cents: -500_000,
                reason: "Future cut".into(),
                ..Default::default()
            });
            let r_base = evaluate_servicing_loan(&base_snap).unwrap();
            let r_fut = evaluate_servicing_loan(&with_future).unwrap();
            assert_eq!(r_base.summary.payoff_quote_cents, r_fut.summary.payoff_quote_cents, "model {:?}", model);
            assert_eq!(r_base.summary.remaining_principal_cents, r_fut.summary.remaining_principal_cents);
            assert_eq!(certify_servicing_loan(&with_future).unwrap().status, "CERTIFIED");
        }

        // --- Issue #3: Reg Z origination-only TILA disclosure, late fees excluded, Markdown wording, Appendix J (c) ---
        let mut r3_base = mk_loan(BillingModel::Amortized, "2025-01-01");
        r3_base.convention = DayCountConvention::Thirty360;
        r3_base.origination_fee_cents = 50_000;
        let rep3_base = evaluate_servicing_loan(&r3_base).unwrap();
        assert_eq!(rep3_base.tila.annual_percentage_rate_pct, 15.6052);
        assert!(rep3_base.markdown_explanation.contains("initial note rate"));
        assert!(!rep3_base.markdown_explanation.contains("initial APR"));

        let mut r3_late = r3_base.clone();
        r3_late.per_term_fees.push(ServicingFeeItem { period: 3, fee_cents: 2_500, label: "Late fee".into(), ..Default::default() });
        let rep3_late = evaluate_servicing_loan(&r3_late).unwrap();
        assert_eq!(rep3_late.tila.annual_percentage_rate_pct, rep3_base.tila.annual_percentage_rate_pct);
        assert_eq!(rep3_late.tila.finance_charge_cents, rep3_base.tila.finance_charge_cents);

        let mut r3_cut = r3_base.clone();
        r3_cut.rate_overrides.push(ServicingRateOverride { effective_date: "2026-01-01".into(), annual_rate_bps: 0, label: "Relief".into(), ..Default::default() });
        let rep3_cut = evaluate_servicing_loan(&r3_cut).unwrap();
        assert_eq!(rep3_cut.tila.annual_percentage_rate_pct, rep3_base.tila.annual_percentage_rate_pct);

        // Appendix J (c)(1)(v): $500 advanced 1978-03-20, 30 weekly $17.60 from 1978-04-21 -> published 14.96%
        let w_start = Ymd::new(1978, 3, 20).unwrap();
        let w_first = Ymd::new(1978, 4, 21).unwrap();
        let weekly_rows: Vec<TilaPaymentRow> = (0..30)
            .map(|k| TilaPaymentRow {
                payment_number: (k + 1) as u32,
                payment_date: w_first.add_days(7 * k).to_iso(),
                payment_amount_cents: 1_760,
                principal_cents: 0,
                interest_cents: 0,
                fees_cents: 0,
                balance_cents: 0,
            })
            .collect();
        let disc_v = generate_tila_disclosure_dated(w_start, 50_000, 0, weekly_rows, 52.0).unwrap();
        assert!((disc_v.annual_percentage_rate_pct - 14.96).abs() < 0.01, "got {}", disc_v.annual_percentage_rate_pct);

        // Appendix J (c)(1)(i): $5,000 advanced 1978-01-10, 24 monthly $230 from 1978-02-10 -> published 9.69%
        let m_start = Ymd::new(1978, 1, 10).unwrap();
        let m_rows: Vec<TilaPaymentRow> = (1..=24)
            .map(|n| TilaPaymentRow {
                payment_number: n,
                payment_date: m_start.add_months(n as i32, Some(10)).to_iso(),
                payment_amount_cents: 23_000,
                principal_cents: 0,
                interest_cents: 0,
                fees_cents: 0,
                balance_cents: 0,
            })
            .collect();
        let disc_i = generate_tila_disclosure_dated(m_start, 500_000, 0, m_rows, 12.0).unwrap();
        assert!((disc_i.annual_percentage_rate_pct - 9.69).abs() < 0.01, "got {}", disc_i.annual_percentage_rate_pct);

        // Appendix J (c)(1)(ii): Exact Regulation Z worked example:
        // $6,000 advanced 1978-02-10, 36 monthly payments of $200 starting 1978-04-01 -> published APR 11.82%
        let long_start = Ymd::new(1978, 2, 10).unwrap();
        let long_rows: Vec<TilaPaymentRow> = (0..36)
            .map(|k| TilaPaymentRow {
                payment_number: (k + 1) as u32,
                payment_date: Ymd::new(1978, 4, 1).unwrap().add_months(k, Some(1)).to_iso(),
                payment_amount_cents: 20_000,
                principal_cents: 0,
                interest_cents: 0,
                fees_cents: 0,
                balance_cents: 0,
            })
            .collect();
        let disc_long_dated = generate_tila_disclosure_dated(long_start, 600_000, 0, long_rows.clone(), 12.0).unwrap();
        assert!(
            (disc_long_dated.annual_percentage_rate_pct - 11.82).abs() <= 0.01,
            "Appendix J (c)(1)(ii) expected 11.82%, got {}",
            disc_long_dated.annual_percentage_rate_pct
        );
        let disc_long_eq = crate::tila::generate_tila_disclosure_with_frequency(600_000, 0, long_rows, 12.0).unwrap();
        assert!(disc_long_dated.annual_percentage_rate_pct < disc_long_eq.annual_percentage_rate_pct);

        // --- Issue #4: replay_fee_ledger missed/short/overpayment/partial-refund/graceDays ---
        let fl_contract = |rules: Vec<FeeRuleDefinition>| FeeLedgerContract {
            start_date: "2025-01-01".into(),
            principal_cents: 1_000_000,
            annual_rate_bps: 1200,
            term_months: 36,
            waterfall: "INTEREST_FEES_PRINCIPAL".into(),
            fee_rules: rules,
            annual_rate_pct: None,
        };
        let fl_no_pay = replay_fee_ledger(&FeeLedgerInput {
            version: "fee-ledger.v1".into(),
            loan_id: "FL-NOPAY".into(),
            as_of: "2025-12-31".into(),
            contract: fl_contract(vec![]),
            events: vec![],
        });
        assert_eq!(fl_no_pay["totals"]["accruedInterestCents"], 110_000);
        assert_eq!(fl_no_pay["totals"]["unpaidInterestCents"], 110_000);

        // Missed M2..M5, paid M1 & M6 (asOf 2025-07-01): accrued 58_840, unpaid 15_626, principal 976_786
        let fl_missed = replay_fee_ledger(&FeeLedgerInput {
            version: "fee-ledger.v1".into(),
            loan_id: "FL-MISS".into(),
            as_of: "2025-07-01".into(),
            contract: fl_contract(vec![]),
            events: vec![
                FeeLedgerEvent::Payment { id: "P1".into(), sequence: 1, effective_date: "2025-02-01".into(), period: 1, amount_cents: 33_214, channel: None },
                FeeLedgerEvent::Payment { id: "P6".into(), sequence: 2, effective_date: "2025-07-01".into(), period: 6, amount_cents: 33_214, channel: None },
            ],
        });
        assert_eq!(fl_missed["totals"]["accruedInterestCents"], 58_840);
        assert_eq!(fl_missed["totals"]["unpaidInterestCents"], 15_626);
        assert_eq!(fl_missed["totals"]["endingPrincipalCents"], 976_786);

        // Short M1 ($50), then M2 ($332.14) -> principal 981_786 (not 976_786!)
        let fl_short = replay_fee_ledger(&FeeLedgerInput {
            version: "fee-ledger.v1".into(),
            loan_id: "FL-SHORT".into(),
            as_of: "2025-03-01".into(),
            contract: fl_contract(vec![]),
            events: vec![
                FeeLedgerEvent::Payment { id: "P1".into(), sequence: 1, effective_date: "2025-02-01".into(), period: 1, amount_cents: 5_000, channel: None },
                FeeLedgerEvent::Payment { id: "P2".into(), sequence: 2, effective_date: "2025-03-01".into(), period: 2, amount_cents: 33_214, channel: None },
            ],
        });
        assert_eq!(fl_short["totals"]["endingPrincipalCents"], 981_786);
        assert_eq!(fl_short["totals"]["unpaidInterestCents"], 0);

        // Overpayment ($20,000 in M1) -> unappliedCashCents == 990_000, endingPrincipal == 0
        let fl_over = replay_fee_ledger(&FeeLedgerInput {
            version: "fee-ledger.v1".into(),
            loan_id: "FL-OVER".into(),
            as_of: "2025-12-31".into(),
            contract: fl_contract(vec![]),
            events: vec![
                FeeLedgerEvent::Payment { id: "P1".into(), sequence: 1, effective_date: "2025-02-01".into(), period: 1, amount_cents: 2_000_000, channel: None },
            ],
        });
        assert_eq!(fl_over["totals"]["endingPrincipalCents"], 0);
        assert_eq!(fl_over["totals"]["unappliedCashCents"], 990_000);

        // Partial $1 refund of $100 capitalized fee -> phantomInterestCents == 2 (NOT 201!)
        let cap_rule = FeeRuleDefinition {
            code: "MODIFICATION_FEE".into(),
            label: "Mod Fee".into(),
            category: "SERVICING".into(),
            policy: "PERMIT".into(),
            calculation: FeeCalculationRule { mode: "FLAT_CENTS".into(), flat_cents: Some(10_000), rate_bps: None, min_cents: None, max_cents: Some(10_000), tiers: None },
            grace_days: None,
            max_occurrences_per_period: Some(1),
            max_occurrences_lifetime: Some(1),
            anti_pyramiding: None,
            exempt_channels: None,
            capitalizes_to_principal: true,
            accrues_interest: true,
            description: None,
        };
        let fl_part = replay_fee_ledger(&FeeLedgerInput {
            version: "fee-ledger.v1".into(),
            loan_id: "FL-PART".into(),
            as_of: "2025-03-02".into(),
            contract: fl_contract(vec![cap_rule.clone()]),
            events: vec![
                FeeLedgerEvent::FeeAssess { id: "E1".into(), sequence: 1, effective_date: "2025-01-15".into(), period: 1, fee_code: "MODIFICATION_FEE".into(), amount_cents: 10_000, channel: None, reason: None },
                FeeLedgerEvent::Payment { id: "E2".into(), sequence: 2, effective_date: "2025-02-01".into(), period: 1, amount_cents: 33_214, channel: None },
                FeeLedgerEvent::Payment { id: "E3".into(), sequence: 3, effective_date: "2025-03-01".into(), period: 2, amount_cents: 33_214, channel: None },
                FeeLedgerEvent::FeeRefund { id: "E4".into(), sequence: 4, effective_date: "2025-03-02".into(), period: 2, fee_id: "E1".into(), amount_cents: 100, mode: "CREDIT_TO_PRINCIPAL".into(), reason: None },
            ],
        });
        assert_eq!(fl_part["retroactiveAudit"]["phantomInterestCents"], 2);
        assert_eq!(fl_part["retroactiveAudit"]["endingBalanceDriftCents"], 2);

        // Grace period + anti-pyramiding + cap + lifetime limit (Issues #4 & #9)
        let late_rule = FeeRuleDefinition {
            code: "LATE_FEE".into(),
            label: "Late Fee".into(),
            category: "DELINQUENCY".into(),
            policy: "PERMIT".into(),
            calculation: FeeCalculationRule { mode: "FLAT_CENTS".into(), flat_cents: Some(2_500), rate_bps: None, min_cents: None, max_cents: Some(2_500), tiers: None },
            grace_days: Some(10),
            max_occurrences_per_period: Some(1),
            max_occurrences_lifetime: Some(1),
            anti_pyramiding: Some(true),
            exempt_channels: None,
            capitalizes_to_principal: false,
            accrues_interest: false,
            description: None,
        };
        let fl_grace_day10 = replay_fee_ledger(&FeeLedgerInput {
            version: "fee-ledger.v1".into(),
            loan_id: "FL-G10".into(),
            as_of: "2025-02-15".into(),
            contract: fl_contract(vec![late_rule.clone()]),
            events: vec![
                FeeLedgerEvent::FeeAssess { id: "E1".into(), sequence: 1, effective_date: "2025-02-11".into(), period: 1, fee_code: "LATE_FEE".into(), amount_cents: 2_500, channel: None, reason: None },
            ],
        });
        assert_eq!(fl_grace_day10["code"], "GRACE_PERIOD_ACTIVE");
        let fl_grace_day11 = replay_fee_ledger(&FeeLedgerInput {
            version: "fee-ledger.v1".into(),
            loan_id: "FL-G11".into(),
            as_of: "2025-02-15".into(),
            contract: fl_contract(vec![late_rule.clone()]),
            events: vec![
                FeeLedgerEvent::FeeAssess { id: "E1".into(), sequence: 1, effective_date: "2025-02-12".into(), period: 1, fee_code: "LATE_FEE".into(), amount_cents: 2_500, channel: None, reason: None },
            ],
        });
        assert_eq!(fl_grace_day11["status"], "CALCULATED");
        let fl_lifetime = replay_fee_ledger(&FeeLedgerInput {
            version: "fee-ledger.v1".into(),
            loan_id: "FL-LIFE".into(),
            as_of: "2025-03-20".into(),
            contract: fl_contract(vec![late_rule.clone()]),
            events: vec![
                FeeLedgerEvent::FeeAssess { id: "E1".into(), sequence: 1, effective_date: "2025-02-12".into(), period: 1, fee_code: "LATE_FEE".into(), amount_cents: 2_500, channel: None, reason: None },
                FeeLedgerEvent::FeeAssess { id: "E2".into(), sequence: 2, effective_date: "2025-03-15".into(), period: 2, fee_code: "LATE_FEE".into(), amount_cents: 2_500, channel: None, reason: None },
            ],
        });
        assert_eq!(fl_lifetime["status"], "RULE_VIOLATION");
        let fl_over_cap = replay_fee_ledger(&FeeLedgerInput {
            version: "fee-ledger.v1".into(),
            loan_id: "FL-CAP".into(),
            as_of: "2025-02-15".into(),
            contract: fl_contract(vec![late_rule.clone()]),
            events: vec![
                FeeLedgerEvent::FeeAssess { id: "E1".into(), sequence: 1, effective_date: "2025-02-12".into(), period: 1, fee_code: "LATE_FEE".into(), amount_cents: 3_000, channel: None, reason: None },
            ],
        });
        assert_eq!(fl_over_cap["status"], "RULE_VIOLATION");
        // Fee pyramiding blocked when borrower tendered full installment in M2 but prior M1 fee siphoned it
        let mut pyr_contract = fl_contract(vec![late_rule.clone()]);
        pyr_contract.waterfall = "FEES_INTEREST_PRINCIPAL".into();
        let mut pyr_rule = late_rule.clone();
        pyr_rule.max_occurrences_lifetime = Some(5);
        pyr_contract.fee_rules = vec![pyr_rule];
        let fl_pyr = replay_fee_ledger(&FeeLedgerInput {
            version: "fee-ledger.v1".into(),
            loan_id: "FL-PYR".into(),
            as_of: "2025-03-20".into(),
            contract: pyr_contract,
            events: vec![
                FeeLedgerEvent::FeeAssess { id: "E1".into(), sequence: 1, effective_date: "2025-02-12".into(), period: 1, fee_code: "LATE_FEE".into(), amount_cents: 2_500, channel: None, reason: None },
                FeeLedgerEvent::Payment { id: "E2".into(), sequence: 2, effective_date: "2025-03-01".into(), period: 2, amount_cents: 33_214, channel: None },
                FeeLedgerEvent::FeeAssess { id: "E3".into(), sequence: 3, effective_date: "2025-03-15".into(), period: 2, fee_code: "LATE_FEE".into(), amount_cents: 2_500, channel: None, reason: None },
            ],
        });
        assert_eq!(fl_pyr["code"], "FEE_PYRAMIDING");

        // --- Issue #5: evaluate_dsi_three_view $1 payment never marks PAID & due date not DELINQUENT ---
        let one_dollar_payments: Vec<DsiReceipt> = (1..=5)
            .map(|m| DsiReceipt { id: format!("P{}", m), date: format!("2025-0{}-20", m), amount_cents: 100, ..Default::default() })
            .collect();
        let d3_none = evaluate_dsi_three_view(&DsiReamortInput {
            start_date: "2025-01-01".into(),
            as_of_date: "2025-06-15".into(),
            principal_cents: 1_000_000,
            annual_rate_bps: 1200,
            term_months: 12,
            convention: DayCountConvention::Actual365,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: vec![],
            payments: vec![],
            annual_rate_pct: None,
        })
        .unwrap();
        let d3_one = evaluate_dsi_three_view(&DsiReamortInput {
            start_date: "2025-01-01".into(),
            as_of_date: "2025-06-15".into(),
            principal_cents: 1_000_000,
            annual_rate_bps: 1200,
            term_months: 12,
            convention: DayCountConvention::Actual365,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: vec![],
            payments: one_dollar_payments,
            annual_rate_pct: None,
        })
        .unwrap();
        assert_eq!(d3_one.paid_term_count, 0);
        assert_eq!(d3_one.delinquent_term_count, 5);
        assert!((d3_one.re_amortized_total_interest_cents - d3_none.re_amortized_total_interest_cents).abs() <= 5);
        assert!(d3_one.ending_unpaid_interest_cents > 50_000);
        let d3_due = evaluate_dsi_three_view(&DsiReamortInput {
            start_date: "2025-01-01".into(),
            as_of_date: "2025-02-01".into(),
            principal_cents: 1_000_000,
            annual_rate_bps: 1200,
            term_months: 12,
            convention: DayCountConvention::Actual365,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: vec![],
            payments: vec![],
            annual_rate_pct: None,
        })
        .unwrap();
        assert_eq!(d3_due.rows[0].term_status, "CURRENT");
        assert!(!d3_due.rows[0].is_delinquent);

        // --- Issue #6: timing interest-first waterfall, neutral wording, Fed Reserve holiday calendar ---
        let dsi_int = replay_dsi_loan(&DsiInput {
            start_date: "2025-01-01".into(),
            principal_cents: 1_000_000,
            annual_rate_bps: 1200,
            convention: DayCountConvention::ActualActual,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: vec![],
            payments: vec![DsiReceipt { id: "P1".into(), date: "2025-01-05".into(), amount_cents: 33_214, ..Default::default() }],
            as_of: Some("2025-02-01".into()),
            ..Default::default()
        })
        .unwrap()
        .total_accrued_interest_cents;
        let t_in = TimingEvaluationInput {
            origination_date: "2025-01-01".into(),
            period_end_date: "2025-02-01".into(),
            payment_captured_at: "2025-01-05T10:00:00-05:00".into(),
            principal_cents: 1_000_000,
            payment_amount_cents: 33_214,
            annual_rate_bps: 1200,
            cutoff_hour: 17,
            cutoff_minute: 0,
            accrual_start: AccrualStartConvention::Day0InclusiveHalfOpen,
            ledger_tz_offset_minutes: None,
            custom_holidays: vec![],
            annual_rate_pct: None,
            convention: None,
            holiday_calendar: crate::timing::HolidayCalendar::default(),
        };
        let t_inf = infer_payment_timing_rule(&t_in, dsi_int).unwrap();
        assert!(t_inf.exact_matches.iter().any(|m| m.rule == EffectiveDateRule::SameDayZerothHour));
        let t_high = infer_payment_timing_rule(&t_in, dsi_int + 500).unwrap();
        assert!(!t_high.diagnosis.contains("unlawful"));
        assert!(t_high.diagnosis.contains("higher than all six modeled posting rules"));

        // Federal Reserve Banks OPEN on Fridays before Saturday holidays (2026-2030) & Juneteenth >= 2021
        for open_fri in ["2026-07-03", "2027-06-18", "2027-12-24", "2027-12-31", "2028-11-10", "2020-06-19"] {
            let d = Ymd::parse(open_fri).unwrap();
            assert!(d.is_business_day(&[]), "{} must be OPEN under Federal Reserve Bank calendar", open_fri);
        }
        assert!(!Ymd::new(2021, 6, 19).unwrap().is_business_day(&[]));
        assert!(Ymd::new(2025, 11, 11).unwrap().is_us_federal_holiday()); // Veterans Day
        assert!(Ymd::new(2025, 11, 27).unwrap().is_us_federal_holiday()); // Thanksgiving
        assert!(Ymd::new(2025, 5, 26).unwrap().is_us_federal_holiday());  // Memorial Day
        // Custom holiday honored in TimingEvaluationInput
        let mut t_custom = t_in.clone();
        t_custom.payment_captured_at = "2025-01-06T10:00:00-05:00".into();
        t_custom.custom_holidays = vec!["2025-01-06".into()];
        let t_custom_rep = evaluate_payment_timing(&t_custom).unwrap();
        assert!(!t_custom_rep.captured_date_is_business_day);
        assert!(t_custom_rep.captured_date_is_holiday);

        // --- Issue #7: verify_loan sub-bp 7.125% rate & infer_rounding_policy extra period rejection ---
        let mut rep7 = HashMap::new();
        rep7.insert("P1".into(), Posting { interest: 59.38, fees: 0.0, principal: 440.62, balance: 9559.38 });
        let v7 = verify_loan(
            &LoanCase {
                loan: Loan {
                    id: "L-7125".into(),
                    loan_amount: 10_000.0,
                    annual_interest_rate: 0.07125,
                    term: 12,
                    start_date: "2025-01-01".into(),
                    payments: vec![LoanPayment { id: "P1".into(), date: "2025-02-01".into(), amount: 500.0, principal_only: false }],
                    ..Default::default()
                },
                reported: rep7,
                seed: None,
            },
            "2025-02-01",
        )
        .unwrap();
        assert!(v7.first_difference.is_none());
        assert_eq!(v7.rows[0].comparisons[0].expected, 59.38);

        // verify_loan DOES flag real discrepancy (Issue #9 mutation killer)
        let mut rep7_bad = HashMap::new();
        rep7_bad.insert("P1".into(), Posting { interest: 59.43, fees: 0.0, principal: 440.57, balance: 9559.43 });
        let v7_bad = verify_loan(
            &LoanCase {
                loan: Loan {
                    id: "L-BAD".into(),
                    loan_amount: 10_000.0,
                    annual_interest_rate: 0.07125,
                    term: 12,
                    start_date: "2025-01-01".into(),
                    payments: vec![LoanPayment { id: "P1".into(), date: "2025-02-01".into(), amount: 500.0, principal_only: false }],
                    ..Default::default()
                },
                reported: rep7_bad,
                seed: None,
            },
            "2025-02-01",
        )
        .unwrap();
        assert!(v7_bad.first_difference.is_some());

        // infer_rounding_policy rejects observed.len() > term_months
        assert!(infer_rounding_policy(1_000_000, 777, 3, &[6475, 4345, 2180, 999_999, 123_456]).is_err());

        // --- Issue #9 remaining mutation killers ---
        // Exact ACTUAL_360 vs ACTUAL_365 distinction
        let int_360 = interest_cents_for_interval(1_000_000, 1200, Ymd::new(2025, 1, 1).unwrap(), Ymd::new(2025, 2, 1).unwrap(), DayCountConvention::Actual360, RoundingMode::RoundHalfEven);
        let int_365 = interest_cents_for_interval(1_000_000, 1200, Ymd::new(2025, 1, 1).unwrap(), Ymd::new(2025, 2, 1).unwrap(), DayCountConvention::Actual365, RoundingMode::RoundHalfEven);
        assert_eq!(int_360, 10_333);
        assert_eq!(int_365, 10_192);

        // Exact LIFO, EqualDistribution, CustomOrder, SemiMonthly (24/yr), unpaid fees in payoff, days_past_due
        assert_eq!(PaymentFrequency::SemiMonthly.periods_per_year(), 24.0);
        let mut lifo_l = mk_loan(BillingModel::Amortized, "2025-04-15");
        lifo_l.allocation_strategy = AllocationStrategy::Lifo;
        lifo_l.per_term_fees.push(ServicingFeeItem { period: 1, fee_cents: 2_500, label: "Fee".into(), ..Default::default() });
        lifo_l.deposits.push(mk_dep("D1", "2025-04-05", 33_214));
        let lifo_r = evaluate_servicing_loan(&lifo_l).unwrap();
        assert_eq!(lifo_r.deposit_traces[0].bills_touched[0], 3); // newest due bill first!
        assert_eq!(lifo_r.bills[0].days_past_due, 73); // 2025-02-01 -> 2025-04-15 = 73d
        assert!(lifo_r.summary.payoff_quote_cents > lifo_r.summary.remaining_principal_cents + lifo_r.summary.accrued_interest_to_snapshot_cents); // includes unpaid fee!

        let mut eq_l = mk_loan(BillingModel::Amortized, "2025-04-15");
        eq_l.allocation_strategy = AllocationStrategy::EqualDistribution;
        eq_l.deposits.push(mk_dep("D1", "2025-04-05", 30_000));
        let eq_r = evaluate_servicing_loan(&eq_l).unwrap();
        assert_eq!(eq_r.bills[0].total_paid_cents, 10_000);
        assert_eq!(eq_r.bills[1].total_paid_cents, 10_000);
        assert_eq!(eq_r.bills[2].total_paid_cents, 10_000);

        let mut cust_l = mk_loan(BillingModel::Amortized, "2025-02-05");
        cust_l.allocation_strategy = AllocationStrategy::CustomOrder;
        cust_l.custom_waterfall = vec!["PRINCIPAL".into(), "INTEREST".into(), "FEES".into()];
        cust_l.deposits.push(mk_dep("D1", "2025-02-01", 10_000));
        let cust_r = evaluate_servicing_loan(&cust_l).unwrap();
        assert_eq!(cust_r.deposit_traces[0].allocated_principal_cents, 10_000);
        assert_eq!(cust_r.deposit_traces[0].allocated_interest_cents, 0);

        // Timing: EndOfDay > IntradayProRata > ZerothHour & Day1 < Day0
        let t_rep = evaluate_payment_timing(&t_in).unwrap();
        let z0 = t_rep.outcomes.iter().find(|o| o.rule == EffectiveDateRule::SameDayZerothHour).unwrap().total_interest_cents;
        let intra = t_rep.outcomes.iter().find(|o| o.rule == EffectiveDateRule::IntradayProRata).unwrap().total_interest_cents;
        let eod = t_rep.outcomes.iter().find(|o| o.rule == EffectiveDateRule::SameDayEndOfDay).unwrap().total_interest_cents;
        assert!(eod > z0);
        assert!(intra >= z0 && intra <= eod);
        let d0_row = t_rep.convention_matrix.iter().find(|c| c.convention == AccrualStartConvention::Day0InclusiveHalfOpen).unwrap();
        let bi_row = t_rep.convention_matrix.iter().find(|c| c.convention == AccrualStartConvention::BothEndpointsInclusive).unwrap();
        let be_row = t_rep.convention_matrix.iter().find(|c| c.convention == AccrualStartConvention::BothEndpointsExclusive).unwrap();
        assert_eq!(bi_row.total_days - d0_row.total_days, 1);
        assert_eq!(d0_row.total_days - be_row.total_days, 1);

        // Certificate tamper killers for INV_BILL_CONSERVATION & INV_CASH_CONSERVATION
        let mut tam_bill = cust_r.clone();
        tam_bill.bills[0].remaining_due_cents += 1;
        assert!(!verify_servicing_report_invariants(&cust_l, &tam_bill).unwrap().invariants.iter().find(|i| i.id == "INV_BILL_CONSERVATION").unwrap().passed);
        let mut tam_cash = cust_r.clone();
        tam_cash.deposit_traces[0].unallocated_excess_cents += 1;
        assert!(!verify_servicing_report_invariants(&cust_l, &tam_cash).unwrap().invariants.iter().find(|i| i.id == "INV_CASH_CONSERVATION").unwrap().passed);
    }

    #[test]
    fn issue_9_cross_engine_and_property_invariants() {
        use crate::calendar::{calculate_payoff_quote, DayCountConvention};
        use crate::dsi::{replay_dsi_loan, DsiInput, DsiReceipt};
        use crate::fee_ledger::{
            replay_fee_ledger, FeeLedgerContract, FeeLedgerEvent, FeeLedgerInput,
        };
        use crate::rounding::RoundingMode;
        use crate::servicing::{
            evaluate_servicing_loan, AllocationStrategy, BillingModel, PaymentFrequency,
            ServicingBalanceMod, ServicingDeposit, ServicingLoanInput, ServicingRateOverride,
        };

        // Deterministic LCG PRNG (zero external deps, reproducible across all platforms)
        let mut seed: u64 = 0x5A1E_9A74_0009_u64;
        let mut next_u64 = || {
            seed = seed.wrapping_mul(6364136223846793005).wrapping_add(1442695040888963407);
            seed
        };

        let convs = [
            DayCountConvention::ActualActual,
            DayCountConvention::Actual360,
            DayCountConvention::Actual365,
            DayCountConvention::Thirty360,
            DayCountConvention::Thirty360Us,
            DayCountConvention::ThirtyActual,
        ];

        // Property 1 + 2 + 3 (Issue #9):
        // (a) A deposit never lowers payoff by more than deposit + saved interest
        // (b) Events after snapshotDate change nothing (deposits, rateOverrides, balanceModifications)
        // (c) Cross-engine exact parity: evaluateServicingLoan (DSI) == replayDsiLoan == calculatePayoffQuote (no-payment baseline)
        for i in 0..120u32 {
            let principal = 50_000 + ((next_u64() % 2_000_000) as i64);
            let rate_bps = 100 + ((next_u64() % 2900) as i64);
            let term = 6 + ((next_u64() % 30) as u32);
            let conv = convs[(next_u64() as usize) % convs.len()];
            let snap_month = 2 + ((next_u64() % 4) as u32);
            let snap_day = 1 + ((next_u64() % 27) as u32);
            let snapshot = format!("2025-{:02}-{:02}", snap_month, snap_day);
            let dep_amount = 100 + ((next_u64() % (principal as u64 / 2)) as i64);
            let dep_date = format!("2025-01-{:02}", 2 + ((next_u64() % 26) as u32));

            let base_loan = ServicingLoanInput {
                id: format!("P9-{}", i),
                name: "Prop9".into(),
                description: String::new(),
                start_date: "2025-01-01".into(),
                snapshot_date: snapshot.clone(),
                principal_cents: principal,
                annual_rate_bps: rate_bps,
                term_months: term,
                term_extension_months: 0,
                origination_fee_cents: 0,
                billing_model: BillingModel::DailySimpleInterest,
                allocation_strategy: AllocationStrategy::Fifo,
                convention: conv,
                rounding_mode: RoundingMode::RoundHalfEven,
                custom_waterfall: vec![],
                rate_overrides: vec![],
                payment_overrides: vec![],
                balance_modifications: vec![],
                per_term_fees: vec![],
                deposits: vec![],
                payment_frequency: PaymentFrequency::Monthly,
                interest_only_periods: 0,
                balloon_payment_cents: None,
                rate_floor_bps: None,
                rate_cap_bps: None,
                skipped_periods: vec![],
                due_date_overrides: vec![],
                convert_excess_to_principal: false,
                pre_bill_days: 0,
                ..Default::default()
            };

            let r_base = evaluate_servicing_loan(&base_loan).unwrap();

            // Cross-engine parity on zero-payment baseline: servicing == replay_dsi_loan == calculate_payoff_quote
            let dsi_base = replay_dsi_loan(&DsiInput {
                start_date: "2025-01-01".into(),
                principal_cents: principal,
                annual_rate_bps: rate_bps,
                convention: conv,
                rounding_mode: RoundingMode::RoundHalfEven,
                rate_changes: vec![],
                payments: vec![],
                as_of: Some(snapshot.clone()),
                ..Default::default()
            })
            .unwrap();
            let quote = calculate_payoff_quote(
                principal,
                rate_bps,
                "2025-01-01",
                &snapshot,
                conv,
                RoundingMode::RoundHalfEven,
                0,
            )
            .unwrap();
            assert_eq!(r_base.summary.payoff_quote_cents, dsi_base.payoff_as_of_cents);
            assert_eq!(r_base.summary.payoff_quote_cents, quote.total_payoff_cents);

            // Deposit payoff reduction bound: payoff_base - payoff_with_dep <= dep + max_interest_saved
            let mut with_dep = base_loan.clone();
            with_dep.deposits.push(ServicingDeposit {
                id: "D1".into(),
                effective_date: dep_date.clone(),
                clearing_date: None,
                amount_cents: dep_amount,
                channel: "ACH".into(),
                active: true,
                is_adhoc_refund: false,
                refunds: vec![],
                note: String::new(),
                ..Default::default()
            });
            let r_dep = evaluate_servicing_loan(&with_dep).unwrap();
            let dsi_dep = replay_dsi_loan(&DsiInput {
                start_date: "2025-01-01".into(),
                principal_cents: principal,
                annual_rate_bps: rate_bps,
                convention: conv,
                rounding_mode: RoundingMode::RoundHalfEven,
                rate_changes: vec![],
                payments: vec![DsiReceipt {
                    id: "D1".into(),
                    date: dep_date.clone(),
                    amount_cents: dep_amount,
                    ..Default::default()
                }],
                as_of: Some(snapshot.clone()),
                ..Default::default()
            })
            .unwrap();
            assert_eq!(r_dep.summary.payoff_quote_cents, dsi_dep.payoff_as_of_cents);
            let max_saved_int = ((dep_amount as i128) * (rate_bps as i128) * 185) / (10_000 * 360) + 5;
            let drop = r_base.summary.payoff_quote_cents - r_dep.summary.payoff_quote_cents;
            assert!(
                drop >= 0 && (drop as i128) <= (dep_amount as i128) + max_saved_int,
                "case {}: payoff drop {} exceeded bound for deposit {} (max_saved_int {})",
                i,
                drop,
                dep_amount,
                max_saved_int
            );

            // Post-snapshotDate invariance across BOTH DSI and Amortized models
            for model in [BillingModel::DailySimpleInterest, BillingModel::Amortized] {
                let mut m_clean = base_loan.clone();
                m_clean.billing_model = model;
                let mut m_future = m_clean.clone();
                m_future.deposits.push(ServicingDeposit {
                    id: "FUT_D".into(),
                    effective_date: "2025-09-15".into(),
                    clearing_date: None,
                    amount_cents: 50_000,
                    channel: "ACH".into(),
                    active: true,
                    is_adhoc_refund: false,
                    refunds: vec![],
                    note: String::new(),
                    ..Default::default()
                });
                m_future.rate_overrides.push(ServicingRateOverride {
                    effective_date: "2025-09-15".into(),
                    annual_rate_bps: 0,
                    label: "Future rate".into(),
                    ..Default::default()
                });
                m_future.balance_modifications.push(ServicingBalanceMod {
                    id: "FUT_BM".into(),
                    effective_date: "2025-09-15".into(),
                    amount_cents: -(principal / 4),
                    reason: "Future write-down".into(),
                    ..Default::default()
                });
                let rc = evaluate_servicing_loan(&m_clean).unwrap();
                let rf = evaluate_servicing_loan(&m_future).unwrap();
                assert_eq!(rc.summary.remaining_principal_cents, rf.summary.remaining_principal_cents);
                assert_eq!(rc.summary.payoff_quote_cents, rf.summary.payoff_quote_cents);
                assert_eq!(
                    rc.summary.accrued_interest_to_snapshot_cents,
                    rf.summary.accrued_interest_to_snapshot_cents
                );
            }
        }

        // Property 4 (Issue #9): Fee-ledger exact cash conservation:
        // total received == allocated interest + allocated fees + allocated principal + unapplied cash
        for amount in [100i64, 10_000, 33_214, 1_500_000] {
            let res = replay_fee_ledger(&FeeLedgerInput {
                version: "fee-ledger.v1".into(),
                loan_id: format!("FL-CONS-{}", amount),
                as_of: "2025-02-01".into(),
                contract: FeeLedgerContract {
                    start_date: "2025-01-01".into(),
                    principal_cents: 1_000_000,
                    annual_rate_bps: 1200,
                    term_months: 12,
                    waterfall: "INTEREST_FEES_PRINCIPAL".into(),
                    fee_rules: vec![],
                    annual_rate_pct: None,
                },
                events: vec![FeeLedgerEvent::Payment {
                    id: "P1".into(),
                    sequence: 1,
                    effective_date: "2025-02-01".into(),
                    period: 1,
                    amount_cents: amount,
                    channel: None,
                }],
            });
            assert_eq!(res["status"], "CALCULATED");
            let t = &res["totals"];
            let paid_int = t["accruedInterestCents"].as_i64().unwrap()
                - t["unpaidInterestCents"].as_i64().unwrap();
            assert_eq!(paid_int, res["steps"][0]["allocatedInterestCents"].as_i64().unwrap());
            let accounted = paid_int
                + t["paidFeesCents"].as_i64().unwrap()
                + t["principalPaidCents"].as_i64().unwrap()
                + t["unappliedCashCents"].as_i64().unwrap();
            assert_eq!(accounted, amount, "fee-ledger cash conservation violated for {}", amount);
        }
    }

    #[test]
    fn issues_14_to_18_regressions_and_all_13_mutation_killers() {
        use crate::calendar::DayCountConvention;
        use crate::dsi::{evaluate_dsi_three_view, replay_dsi_loan, DsiInput, DsiReamortInput, DsiReceipt};
        use crate::fee_ledger::{
            replay_fee_ledger, FeeCalculationRule, FeeLedgerContract, FeeLedgerEvent,
            FeeLedgerInput, FeeRuleDefinition,
        };
        use crate::fixed_monthly::try_build_fixed_monthly_schedule;
        use crate::formal_proofs::certify_servicing_loan;
        use crate::rounding::RoundingMode;
        use crate::servicing::{
            evaluate_servicing_loan, AllocationStrategy, BillingModel, PaymentFrequency,
            ServicingBalanceMod, ServicingDeposit, ServicingFeeItem, ServicingLoanInput,
            ServicingPaymentOverride, ServicingRefund,
        };
        use crate::tila::{generate_tila_disclosure_dated, TilaPaymentRow};
        use crate::timing::{
            evaluate_payment_timing, AccrualStartConvention, EffectiveDateRule,
            TimingEvaluationInput,
        };
        use crate::verify::LoanCase;

        // ==================== ISSUE #14: deny_unknown_fields on fee_ledger & verify + missed-month retroactiveAudit ====================
        for bad_rule_json in [
            r#"{"code":"LATE_FEE","label":"Late","category":"DELINQUENCY","policy":"PERMIT","calculation":{"mode":"FLAT_CENTS","flatCents":1500},"gracedays":10,"capitalizesToPrincipal":false,"accruesInterest":false}"#,
            r#"{"code":"LATE_FEE","label":"Late","category":"DELINQUENCY","policy":"PERMIT","calculation":{"mode":"FLAT_CENTS","flatCents":1500},"maxOccurencesPerPeriod":1,"capitalizesToPrincipal":false,"accruesInterest":false}"#,
            r#"{"code":"LATE_FEE","label":"Late","category":"DELINQUENCY","policy":"PERMIT","calculation":{"mode":"FLAT_CENTS","flatCents":1500},"maxOccurencesLifetime":1,"capitalizesToPrincipal":false,"accruesInterest":false}"#,
            r#"{"code":"LATE_FEE","label":"Late","category":"DELINQUENCY","policy":"PERMIT","calculation":{"mode":"PERCENT_OF_INSTALLMENT","rateBps":5000,"maxcents":2500},"capitalizesToPrincipal":false,"accruesInterest":false}"#,
            r#"{"code":"LATE_FEE","label":"Late","category":"DELINQUENCY","policy":"PERMIT","calculation":{"mode":"FLAT_CENTS","flatCents":1500},"antiPyramidingTypo":true,"capitalizesToPrincipal":false,"accruesInterest":false}"#,
            r#"{"code":"LATE_FEE","label":"Late","category":"DELINQUENCY","policy":"PERMIT","calculation":{"mode":"FLAT_CENTS","flatCents":1500},"exemptChannel":["ACH_AUTOPAY"],"capitalizesToPrincipal":false,"accruesInterest":false}"#,
        ] {
            let parsed: Result<crate::fee_ledger::FeeRuleDefinition, _> = serde_json::from_str(bad_rule_json);
            assert!(parsed.is_err(), "Misspelled fee rule field must fail closed: {}", bad_rule_json);
        }
        let bad_verify_json = r#"{"loan":{"id":"L1","loanAmount":10000,"annualInterestRate":0.12,"term":12,"startDate":"2025-01-01","payments":[],"unknownField":1},"reported":{}}"#;
        assert!(serde_json::from_str::<LoanCase>(bad_verify_json).is_err());

        // Issue #14 Part B: missed-month retroactiveAudit remediation reaches fullyRemediated == true & drift == 0
        let make_r13b = |credit: Option<i64>| {
            let mut events = vec![
                FeeLedgerEvent::FeeAssess { id: "E1".into(), sequence: 1, effective_date: "2025-01-15".into(), period: 1, fee_code: "MODIFICATION_FEE".into(), amount_cents: 10_000, channel: None, reason: None },
                FeeLedgerEvent::Payment { id: "E2".into(), sequence: 2, effective_date: "2025-02-01".into(), period: 1, amount_cents: 33_214, channel: None },
                FeeLedgerEvent::Payment { id: "E3".into(), sequence: 3, effective_date: "2025-03-01".into(), period: 2, amount_cents: 33_214, channel: None },
                FeeLedgerEvent::FeeRefund { id: "E4".into(), sequence: 4, effective_date: "2025-03-02".into(), period: 3, fee_id: "E1".into(), amount_cents: 10_000, mode: "CREDIT_TO_PRINCIPAL".into(), reason: None },
            ];
            if let Some(c) = credit {
                events.push(FeeLedgerEvent::InterestAdjust {
                    id: "E5".into(),
                    sequence: 5,
                    effective_date: "2025-06-15".into(),
                    period: 6,
                    amount_cents: c,
                    reference_fee_id: Some("E1".into()),
                    reason: "FEE_REVERSAL_RETRO_INTEREST".into(),
                });
            }
            replay_fee_ledger(&FeeLedgerInput {
                version: "fee-ledger.v1".into(),
                loan_id: "R13B".into(),
                as_of: "2025-06-20".into(),
                contract: FeeLedgerContract {
                    start_date: "2025-01-01".into(),
                    principal_cents: 1_000_000,
                    annual_rate_bps: 1200,
                    term_months: 36,
                    waterfall: "INTEREST_FEES_PRINCIPAL".into(),
                    fee_rules: vec![FeeRuleDefinition {
                        code: "MODIFICATION_FEE".into(),
                        label: "Loan Modification Fee".into(),
                        category: "MODIFICATION".into(),
                        policy: "PERMIT".into(),
                        calculation: FeeCalculationRule {
                            mode: "FLAT_CENTS".into(),
                            flat_cents: Some(10_000),
                            rate_bps: None,
                            min_cents: None,
                            max_cents: Some(10_000),
                            tiers: None,
                        },
                        grace_days: None,
                        max_occurrences_per_period: Some(1),
                        max_occurrences_lifetime: Some(1),
                        anti_pyramiding: None,
                        exempt_channels: None,
                        capitalizes_to_principal: true,
                        accrues_interest: true,
                        description: None,
                    }],
                    annual_rate_pct: None,
                },
                events,
            })
        };
        let req_adj = make_r13b(None)["retroactiveAudit"]["requiredInterestAdjustmentCents"].as_i64().unwrap();
        assert_eq!(req_adj, -207);
        let after_adj = make_r13b(Some(req_adj));
        assert_eq!(after_adj["retroactiveAudit"]["fullyRemediated"], true);
        assert_eq!(after_adj["retroactiveAudit"]["endingBalanceDriftCents"], 0);

        // ==================== ISSUE #15: All 4 Servicing Gaps + Calendar SemiMonthly ====================
        let mk_base = |model: BillingModel, snap: &str| ServicingLoanInput {
            id: "ISS15".into(),
            name: "Repro".into(),
            description: String::new(),
            start_date: "2025-01-01".into(),
            snapshot_date: snap.into(),
            principal_cents: 1_000_000,
            annual_rate_bps: 1200,
            term_months: 12,
            term_extension_months: 0,
            origination_fee_cents: 0,
            billing_model: model,
            allocation_strategy: AllocationStrategy::Fifo,
            convention: DayCountConvention::Actual365,
            rounding_mode: RoundingMode::RoundHalfEven,
            custom_waterfall: vec![],
            rate_overrides: vec![],
            payment_overrides: vec![],
            balance_modifications: vec![],
            per_term_fees: vec![],
            deposits: vec![],
            payment_frequency: PaymentFrequency::Monthly,
            interest_only_periods: 0,
            balloon_payment_cents: None,
            rate_floor_bps: None,
            rate_cap_bps: None,
            skipped_periods: vec![],
            due_date_overrides: vec![],
            convert_excess_to_principal: false,
            pre_bill_days: 0,
            ..Default::default()
        };
        let plan = try_build_fixed_monthly_schedule(Ymd::new(2025, 1, 1).unwrap(), 1_000_000, 1200, 12).unwrap();

        // Case 1: 12 payments 15 days late, viewed 2026-03-01 -> past due == payoff ($52.80)
        let mut c1 = mk_base(BillingModel::DailySimpleInterest, "2026-03-01");
        c1.deposits = plan
            .schedule
            .iter()
            .enumerate()
            .map(|(idx, r)| ServicingDeposit {
                id: format!("D{}", idx + 1),
                effective_date: Ymd::parse(&r.due_date).unwrap().add_days(15).to_iso(),
                clearing_date: None,
                amount_cents: plan.regular_payment_cents,
                channel: "ACH".into(),
                active: true,
                is_adhoc_refund: false,
                refunds: vec![],
                note: String::new(),
                ..Default::default()
            })
            .collect();
        let r1 = evaluate_servicing_loan(&c1).unwrap();
        assert_eq!(r1.summary.payoff_quote_cents, 5_280);
        assert_eq!(r1.summary.total_past_due_cents, 5_280);
        assert!(r1.highlights.is_past_due);
        assert_eq!(r1.bills[11].remaining_due_cents, 5_280);
        assert_eq!(r1.bills[11].days_past_due, 59);
        assert_eq!(certify_servicing_loan(&c1).unwrap().status, "CERTIFIED");

        // Case 2: Paid off 2025-03-15, $500 added back 2025-06-01, payoff 2025-07-01 -> $504.93
        let mut c2 = mk_base(BillingModel::DailySimpleInterest, "2025-07-01");
        c2.deposits.push(ServicingDeposit {
            id: "D1".into(),
            effective_date: "2025-03-15".into(),
            clearing_date: None,
            amount_cents: 1_100_000,
            channel: "ACH".into(),
            active: true,
            is_adhoc_refund: false,
            refunds: vec![],
            note: String::new(),
            ..Default::default()
        });
        c2.balance_modifications.push(ServicingBalanceMod {
            id: "M1".into(),
            effective_date: "2025-06-01".into(),
            amount_cents: 50_000,
            reason: "Returned final pmt".into(),
            ..Default::default()
        });
        let r2 = evaluate_servicing_loan(&c2).unwrap();
        assert_eq!(r2.summary.payoff_quote_cents, 50_493);
        assert_eq!(certify_servicing_loan(&c2).unwrap().status, "CERTIFIED");

        // Case 3: AMORTIZED, $5,000 prepaid on 2025-01-10, payoff next day -> ~502047 (credits ALL future prepaid interest!)
        let mut c3 = mk_base(BillingModel::Amortized, "2025-01-11");
        c3.term_months = 36;
        c3.deposits.push(ServicingDeposit {
            id: "D1".into(),
            effective_date: "2025-01-10".into(),
            clearing_date: None,
            amount_cents: 500_000,
            channel: "ACH".into(),
            active: true,
            is_adhoc_refund: false,
            refunds: vec![],
            note: String::new(),
            ..Default::default()
        });
        let r3 = evaluate_servicing_loan(&c3).unwrap();
        assert!(
            r3.summary.payoff_quote_cents >= 500_000 && r3.summary.payoff_quote_cents <= 504_000,
            "Amortized $5k prepay payoff expected ~$5,020-$5,030, got {}",
            r3.summary.payoff_quote_cents
        );
        assert_eq!(certify_servicing_loan(&c3).unwrap().status, "CERTIFIED");

        // Case 4: Paid off early 2025-03-15, viewed 2026-03-01 -> 0 bills past due
        let mut c4 = mk_base(BillingModel::DailySimpleInterest, "2026-03-01");
        c4.deposits.push(ServicingDeposit {
            id: "D1".into(),
            effective_date: "2025-03-15".into(),
            clearing_date: None,
            amount_cents: 1_100_000,
            channel: "ACH".into(),
            active: true,
            is_adhoc_refund: false,
            refunds: vec![],
            note: String::new(),
            ..Default::default()
        });
        let r4 = evaluate_servicing_loan(&c4).unwrap();
        assert!(r4.highlights.is_paid_in_full);
        assert!(r4.bills.iter().all(|b| b.days_past_due == 0 && b.remaining_due_cents == 0 && b.status == "PAID"));
        assert_eq!(certify_servicing_loan(&c4).unwrap().status, "CERTIFIED");

        // SemiMonthly calendar progression: 24th payment on 2026-01-01, 48th on 2027-01-01
        let sm_start = Ymd::new(2025, 1, 1).unwrap();
        assert_eq!(PaymentFrequency::SemiMonthly.due_date_for_period(sm_start, 24).to_iso(), "2026-01-01");
        assert_eq!(PaymentFrequency::SemiMonthly.due_date_for_period(sm_start, 48).to_iso(), "2027-01-01");

        // ==================== ISSUE #16: DSI Three-View FIFO & Multi-Payment Partial Term ====================
        let tv_late = evaluate_dsi_three_view(&DsiReamortInput {
            start_date: "2025-01-01".into(),
            as_of_date: "2025-05-10".into(),
            principal_cents: 1_000_000,
            annual_rate_bps: 1200,
            annual_rate_pct: None,
            term_months: 12,
            convention: DayCountConvention::Actual365,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: vec![],
            payments: ["2025-02-04", "2025-03-04", "2025-04-04", "2025-05-04"]
                .iter()
                .enumerate()
                .map(|(idx, d)| DsiReceipt { id: format!("P{}", idx + 1), date: (*d).into(), amount_cents: 88_849, ..Default::default() })
                .collect(),
        })
        .unwrap();
        assert_eq!(tv_late.delinquent_term_count, 0);

        let tv_catchup = evaluate_dsi_three_view(&DsiReamortInput {
            start_date: "2025-01-01".into(),
            as_of_date: "2025-03-15".into(),
            principal_cents: 1_000_000,
            annual_rate_bps: 1200,
            annual_rate_pct: None,
            term_months: 12,
            convention: DayCountConvention::Actual365,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: vec![],
            payments: vec![DsiReceipt { id: "P1".into(), date: "2025-03-10".into(), amount_cents: 177_698, ..Default::default() }],
        })
        .unwrap();
        assert_eq!(tv_catchup.delinquent_term_count, 0);

        let two_parts = vec![
            DsiReceipt { id: "P1".into(), date: "2025-01-05".into(), amount_cents: 70_000, ..Default::default() },
            DsiReceipt { id: "P2".into(), date: "2025-01-28".into(), amount_cents: 100, ..Default::default() },
        ];
        let tv_parts = evaluate_dsi_three_view(&DsiReamortInput {
            start_date: "2025-01-01".into(),
            as_of_date: "2025-03-15".into(),
            principal_cents: 1_000_000,
            annual_rate_bps: 1200,
            term_months: 12,
            convention: DayCountConvention::Actual365,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: vec![],
            payments: two_parts.clone(),
            annual_rate_pct: None,
        })
        .unwrap();
        let dsi_parts = replay_dsi_loan(&DsiInput {
            start_date: "2025-01-01".into(),
            principal_cents: 1_000_000,
            annual_rate_bps: 1200,
            convention: DayCountConvention::Actual365,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: vec![],
            payments: two_parts,
            as_of: Some("2025-02-01".into()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(tv_parts.rows[0].re_amortized_interest_cents, 9_582);
        assert_eq!(tv_parts.rows[0].re_amortized_interest_cents, dsi_parts.total_accrued_interest_cents);

        // ==================== ISSUE #18: ALL 13 SURVIVING MUTATION KILLERS ====================
        // 1. DSI LIFO pays newest due bill first
        let mut dsi_lifo = mk_base(BillingModel::DailySimpleInterest, "2025-04-15");
        dsi_lifo.allocation_strategy = AllocationStrategy::Lifo;
        dsi_lifo.deposits.push(ServicingDeposit { id: "D1".into(), effective_date: "2025-04-05".into(), clearing_date: None, amount_cents: 88_849, channel: "ACH".into(), active: true, is_adhoc_refund: false, refunds: vec![], note: String::new(), ..Default::default() });
        let r_dsi_lifo = evaluate_servicing_loan(&dsi_lifo).unwrap();
        assert_eq!(r_dsi_lifo.deposit_traces[0].bills_touched[0], 3);

        // 2. DSI unpaid fees included in payoff
        let mut dsi_fee = mk_base(BillingModel::DailySimpleInterest, "2025-02-15");
        let r_dsi_nofee = evaluate_servicing_loan(&dsi_fee).unwrap();
        dsi_fee.per_term_fees.push(ServicingFeeItem { period: 1, fee_cents: 3_500, label: "Late".into(), ..Default::default() });
        let r_dsi_fee = evaluate_servicing_loan(&dsi_fee).unwrap();
        assert_eq!(r_dsi_fee.summary.payoff_quote_cents - r_dsi_nofee.summary.payoff_quote_cents, 3_500);

        // 3. DSI refund dated AFTER snapshot is NOT applied early
        let mut dsi_fut_ref = mk_base(BillingModel::DailySimpleInterest, "2025-02-15");
        dsi_fut_ref.deposits.push(ServicingDeposit {
            id: "D1".into(),
            effective_date: "2025-02-01".into(),
            clearing_date: None,
            amount_cents: 50_000,
            channel: "ACH".into(),
            active: true,
            is_adhoc_refund: false,
            refunds: vec![ServicingRefund { id: "R1".into(), effective_date: "2025-04-01".into(), amount_cents: 50_000, reason: "Future".into(), ..Default::default() }],
            note: String::new(),
            ..Default::default()
        });
        let r_dsi_fut_ref = evaluate_servicing_loan(&dsi_fut_ref).unwrap();
        assert_eq!(r_dsi_fut_ref.summary.total_refunded_cents, 0);
        assert_eq!(r_dsi_fut_ref.deposit_traces[0].net_applied_cents, 50_000);

        // 4. DSI custom payment order respected (PRINCIPAL before INTEREST)
        let mut dsi_cust = mk_base(BillingModel::DailySimpleInterest, "2025-02-05");
        dsi_cust.allocation_strategy = AllocationStrategy::CustomOrder;
        dsi_cust.custom_waterfall = vec!["PRINCIPAL".into(), "INTEREST".into(), "FEES".into()];
        dsi_cust.deposits.push(ServicingDeposit { id: "D1".into(), effective_date: "2025-02-01".into(), clearing_date: None, amount_cents: 10_000, channel: "ACH".into(), active: true, is_adhoc_refund: false, refunds: vec![], note: String::new(), ..Default::default() });
        let r_dsi_cust = evaluate_servicing_loan(&dsi_cust).unwrap();
        assert_eq!(r_dsi_cust.deposit_traces[0].allocated_principal_cents, 10_000);
        assert_eq!(r_dsi_cust.deposit_traces[0].allocated_interest_cents, 0);

        // 5 & 7. Amortized skipped payment: deferred interest included in payoff AND carried into next bill (not forgiven)
        let mut am_skip = mk_base(BillingModel::Amortized, "2025-03-01");
        am_skip.convention = DayCountConvention::Thirty360;
        am_skip.skipped_periods = vec![2];
        let r_am_skip = evaluate_servicing_loan(&am_skip).unwrap();
        assert!(r_am_skip.bills[2].scheduled_interest_cents > r_am_skip.bills[0].scheduled_interest_cents);
        assert!(r_am_skip.summary.accrued_interest_to_snapshot_cents >= 19_000);

        // 6. Amortized prepaid future interest credited in payoff (already verified in c3 above; assert strict delta vs uncredited)
        assert!(r3.summary.payoff_quote_cents < 510_000);

        // 8. Large payment override cannot pay off balloon early
        let mut bal_ovr = mk_base(BillingModel::Amortized, "2025-02-01");
        bal_ovr.balloon_payment_cents = Some(400_000);
        bal_ovr.payment_overrides.push(ServicingPaymentOverride { period: 1, payment_cents: 800_000, reason: "Big".into(), ..Default::default() });
        let r_bal_ovr = evaluate_servicing_loan(&bal_ovr).unwrap();
        assert!(r_bal_ovr.bills[0].closing_balance_cents >= 400_000);
        assert!(r_bal_ovr.bills[11].scheduled_principal_cents >= 400_000);

        // 9. TILA finance charge includes origination fee
        let mut tila_orig = mk_base(BillingModel::Amortized, "2025-02-01");
        let r_no_orig = evaluate_servicing_loan(&tila_orig).unwrap();
        tila_orig.origination_fee_cents = 50_000;
        let r_with_orig = evaluate_servicing_loan(&tila_orig).unwrap();
        assert_eq!(r_with_orig.tila.finance_charge_cents - r_no_orig.tila.finance_charge_cents, 50_000);

        // 10. TILA APR & finance charge reflect interest-only periods
        let mut tila_io = mk_base(BillingModel::Amortized, "2025-02-01");
        tila_io.interest_only_periods = 4;
        let r_io = evaluate_servicing_loan(&tila_io).unwrap();
        assert!(r_io.tila.finance_charge_cents > r_no_orig.tila.finance_charge_cents);

        // 11. Three-view re-amortized payment uses remaining term (not full original term)
        let tv_delinq = evaluate_dsi_three_view(&DsiReamortInput {
            start_date: "2025-01-01".into(),
            as_of_date: "2025-04-15".into(),
            principal_cents: 1_000_000,
            annual_rate_bps: 1200,
            term_months: 12,
            convention: DayCountConvention::Actual365,
            rounding_mode: RoundingMode::RoundHalfEven,
            rate_changes: vec![],
            payments: vec![],
            annual_rate_pct: None,
        })
        .unwrap();
        // After 3 missed terms, re-amortizing $10,000 over remaining 9 terms MUST exceed original 12-term $888.49 payment!
        assert!(tv_delinq.rows[4].re_amortized_total_payment_cents > 110_000);

        // 12. Timing intraday rule depends on time of day (02:00 vs 22:00 on $10M loan)
        let mk_t = |ts: &str, conv: AccrualStartConvention| TimingEvaluationInput {
            origination_date: "2025-01-01".into(),
            period_end_date: "2025-02-01".into(),
            payment_captured_at: ts.into(),
            principal_cents: 100_000_000,
            payment_amount_cents: 50_000_000,
            annual_rate_bps: 2400,
            cutoff_hour: 17,
            cutoff_minute: 0,
            accrual_start: conv,
            ledger_tz_offset_minutes: Some(0),
            custom_holidays: vec![],
            annual_rate_pct: None,
            convention: None,
            holiday_calendar: crate::timing::HolidayCalendar::default(),
        };
        let t_early = evaluate_payment_timing(&mk_t("2025-01-15T02:00:00Z", AccrualStartConvention::Day0InclusiveHalfOpen)).unwrap();
        let t_late = evaluate_payment_timing(&mk_t("2025-01-15T22:00:00Z", AccrualStartConvention::Day0InclusiveHalfOpen)).unwrap();
        let i_early = t_early.outcomes.iter().find(|o| o.rule == EffectiveDateRule::IntradayProRata).unwrap().total_interest_cents;
        let i_late = t_late.outcomes.iter().find(|o| o.rule == EffectiveDateRule::IntradayProRata).unwrap().total_interest_cents;
        assert!(i_late > i_early, "Intraday rule must depend on capture time: early={} late={}", i_early, i_late);

        // 13. Timing Day-1 vs Day-0 produces distinct accrual on payment-at-origination boundary
        let t_d0 = evaluate_payment_timing(&mk_t("2025-01-15T12:00:00Z", AccrualStartConvention::Day0InclusiveHalfOpen)).unwrap();
        let t_d1 = evaluate_payment_timing(&mk_t("2025-01-15T12:00:00Z", AccrualStartConvention::Day1ExclusiveHalfOpen)).unwrap();
        let z0_d0 = t_d0.outcomes.iter().find(|o| o.rule == EffectiveDateRule::SameDayZerothHour).unwrap().total_interest_cents;
        let z0_d1 = t_d1.outcomes.iter().find(|o| o.rule == EffectiveDateRule::SameDayZerothHour).unwrap().total_interest_cents;
        assert_ne!(z0_d0, z0_d1, "Day-1 exclusive must differ from Day-0 inclusive: d0={} d1={}", z0_d0, z0_d1);

        // ==================== ISSUE #18: ALL 18 SINGLE-ADVANCE APPENDIX J (c) WORKED EXAMPLES ====================
        // Helper to build regular payment streams
        let reg_monthly = |first: Ymd, count: usize, amt: i64| -> Vec<TilaPaymentRow> {
            (0..count)
                .map(|k| TilaPaymentRow {
                    payment_number: (k + 1) as u32,
                    payment_date: first.add_months(k as i32, Some(first.day)).to_iso(),
                    payment_amount_cents: amt,
                    principal_cents: 0,
                    interest_cents: 0,
                    fees_cents: 0,
                    balance_cents: 0,
                })
                .collect()
        };
        let reg_days = |first: Ymd, step_days: i64, count: usize, amt: i64| -> Vec<TilaPaymentRow> {
            (0..count)
                .map(|k| TilaPaymentRow {
                    payment_number: (k + 1) as u32,
                    payment_date: first.add_days(k as i64 * step_days).to_iso(),
                    payment_amount_cents: amt,
                    principal_cents: 0,
                    interest_cents: 0,
                    fees_cents: 0,
                    balance_cents: 0,
                })
                .collect()
        };
        let assert_apr = |label: &str, start: Ymd, amt: i64, rows: Vec<TilaPaymentRow>, freq: f64, expected: f64, tol: f64| {
            let d = generate_tila_disclosure_dated(start, amt, 0, rows, freq).unwrap();
            assert!(
                (d.annual_percentage_rate_pct - expected).abs() <= tol,
                "Appendix J {} expected {}% (+/-{}%), got {}%",
                label, expected, tol, d.annual_percentage_rate_pct
            );
        };

        // (c)(1)(i) Regular monthly: $5,000, 1978-01-10, 24x $230 from 1978-02-10 -> 9.69%
        assert_apr("(c)(1)(i)", Ymd::new(1978, 1, 10).unwrap(), 500_000, reg_monthly(Ymd::new(1978, 2, 10).unwrap(), 24, 23_000), 12.0, 9.69, 0.01);
        // (c)(1)(ii) Monthly long first period: $6,000, 1978-02-10, 36x $200 from 1978-04-01 -> 11.82%
        assert_apr("(c)(1)(ii)", Ymd::new(1978, 2, 10).unwrap(), 600_000, reg_monthly(Ymd::new(1978, 4, 1).unwrap(), 36, 20_000), 12.0, 11.82, 0.01);
        // (c)(1)(iii) Monthly short first period: $5,000, 1978-04-01, 24x $230 from 1978-04-11 -> 10.25%
        assert_apr("(c)(1)(iii)", Ymd::new(1978, 4, 1).unwrap(), 500_000, reg_monthly(Ymd::new(1978, 4, 11).unwrap(), 24, 23_000), 12.0, 10.25, 0.01);
        // (c)(1)(iv) Monthly irregular first & final: $5,000, 1978-01-10, 23x $230 from 1978-02-10 + $280 on 1980-01-10 -> 10.50%
        {
            let mut rows = reg_monthly(Ymd::new(1978, 2, 10).unwrap(), 23, 23_000);
            rows.push(TilaPaymentRow { payment_number: 24, payment_date: "1980-01-10".into(), payment_amount_cents: 28_000, principal_cents: 0, interest_cents: 0, fees_cents: 0, balance_cents: 0 });
            assert_apr("(c)(1)(iv)", Ymd::new(1978, 1, 10).unwrap(), 500_000, rows, 12.0, 10.50, 0.01);
        }
        // (c)(1)(v) Monthly irregular final: $5,000, 1978-01-10, 23x $230 + $250 -> 10.02%
        {
            let mut rows = reg_monthly(Ymd::new(1978, 2, 10).unwrap(), 23, 23_000);
            rows.push(TilaPaymentRow { payment_number: 24, payment_date: "1980-01-10".into(), payment_amount_cents: 25_000, principal_cents: 0, interest_cents: 0, fees_cents: 0, balance_cents: 0 });
            assert_apr("(c)(1)(v)", Ymd::new(1978, 1, 10).unwrap(), 500_000, rows, 12.0, 10.02, 0.02);
        }
        // (c)(2)(i) Semi-monthly: $5,000, 1978-01-10, 48x $115 from 1978-01-25 (10th/25th) -> 9.86%
        {
            let mut rows = Vec::new();
            let mut y = 1978;
            let mut m = 1u8;
            for k in 0..48 {
                let d = if k % 2 == 0 { 25 } else { 10 };
                if k % 2 == 1 {
                    m += 1;
                    if m > 12 { m = 1; y += 1; }
                }
                rows.push(TilaPaymentRow { payment_number: (k + 1) as u32, payment_date: Ymd::new(y, m, d).unwrap().to_iso(), payment_amount_cents: 11_500, principal_cents: 0, interest_cents: 0, fees_cents: 0, balance_cents: 0 });
            }
            assert_apr("(c)(2)(i)", Ymd::new(1978, 1, 10).unwrap(), 500_000, rows, 24.0, 9.86, 0.02);
        }
        // (c)(3)(i) Biweekly: $5,000, 1978-01-10, 26x $200 from 1978-01-24 -> 7.61%
        assert_apr("(c)(3)(i)", Ymd::new(1978, 1, 10).unwrap(), 500_000, reg_days(Ymd::new(1978, 1, 24).unwrap(), 14, 26, 20_000), 26.0, 7.61, 0.01);
        // (c)(3)(ii) Biweekly long first period: $5,000, 1978-01-10, 26x $200 from 1978-02-07 -> 7.09%
        assert_apr("(c)(3)(ii)", Ymd::new(1978, 1, 10).unwrap(), 500_000, reg_days(Ymd::new(1978, 2, 7).unwrap(), 14, 26, 20_000), 26.0, 7.09, 0.02);
        // (c)(4)(i) Quarterly: $10,000, 1978-01-10, 12x $1,000 from 1978-04-10 -> 11.70%
        {
            let rows: Vec<TilaPaymentRow> = (0..12)
                .map(|k| TilaPaymentRow { payment_number: (k + 1) as u32, payment_date: Ymd::new(1978, 4, 10).unwrap().add_months(k * 3, Some(10)).to_iso(), payment_amount_cents: 100_000, principal_cents: 0, interest_cents: 0, fees_cents: 0, balance_cents: 0 })
                .collect();
            assert_apr("(c)(4)(i)", Ymd::new(1978, 1, 10).unwrap(), 1_000_000, rows, 4.0, 11.70, 0.02);
        }
        // (c)(4)(ii) Every 2 months (6/yr): $10,000, 1978-01-10, 18x $600 from 1978-03-10 -> 4.94% exact actuarial
        {
            let rows: Vec<TilaPaymentRow> = (0..18)
                .map(|k| TilaPaymentRow { payment_number: (k + 1) as u32, payment_date: Ymd::new(1978, 3, 10).unwrap().add_months(k * 2, Some(10)).to_iso(), payment_amount_cents: 60_000, principal_cents: 0, interest_cents: 0, fees_cents: 0, balance_cents: 0 })
                .collect();
            assert_apr("(c)(4)(ii)", Ymd::new(1978, 1, 10).unwrap(), 1_000_000, rows, 6.0, 4.94, 0.02);
        }
        // (c)(4)(iii) Semi-annual: $10,000, 1978-01-10, 6x $2,000 from 1978-07-10 -> 10.94%
        {
            let rows: Vec<TilaPaymentRow> = (0..6)
                .map(|k| TilaPaymentRow { payment_number: (k + 1) as u32, payment_date: Ymd::new(1978, 7, 10).unwrap().add_months(k * 6, Some(10)).to_iso(), payment_amount_cents: 200_000, principal_cents: 0, interest_cents: 0, fees_cents: 0, balance_cents: 0 })
                .collect();
            assert_apr("(c)(4)(iii)", Ymd::new(1978, 1, 10).unwrap(), 1_000_000, rows, 2.0, 10.94, 0.02);
        }
        // (c)(5)(i) Single payment <= 1 yr (6 months): $1,000, 1978-01-10, 1x $1,050 on 1978-07-10 -> 10.00%
        assert_apr("(c)(5)(i)", Ymd::new(1978, 1, 10).unwrap(), 100_000, vec![TilaPaymentRow { payment_number: 1, payment_date: "1978-07-10".into(), payment_amount_cents: 105_000, principal_cents: 0, interest_cents: 0, fees_cents: 0, balance_cents: 0 }], 2.0, 10.00, 0.02);
        // (c)(5)(ii) Single payment 1 yr: $1,000, 1978-01-10, 1x $1,100 on 1979-01-10 -> 10.00%
        assert_apr("(c)(5)(ii)", Ymd::new(1978, 1, 10).unwrap(), 100_000, vec![TilaPaymentRow { payment_number: 1, payment_date: "1979-01-10".into(), payment_amount_cents: 110_000, principal_cents: 0, interest_cents: 0, fees_cents: 0, balance_cents: 0 }], 1.0, 10.00, 0.02);
        // (c)(5)(iii) Single payment > 1 yr (18 months): $1,000, 1978-01-10, 1x $1,134 on 1979-07-10 -> 8.68% exact Appendix J (1 + i)(1 + 0.5i) = 1.134
        assert_apr("(c)(5)(iii)", Ymd::new(1978, 1, 10).unwrap(), 100_000, vec![TilaPaymentRow { payment_number: 1, payment_date: "1979-07-10".into(), payment_amount_cents: 113_400, principal_cents: 0, interest_cents: 0, fees_cents: 0, balance_cents: 0 }], 1.0, 8.68, 0.01);
        // (c)(6)(i) Weekly: $1,000, 1978-01-10, 52x $21 from 1978-01-17 -> 17.55% exact actuarial
        assert_apr("(c)(6)(i)", Ymd::new(1978, 1, 10).unwrap(), 100_000, reg_days(Ymd::new(1978, 1, 17).unwrap(), 7, 52, 2_100), 52.0, 17.55, 0.02);
    }

    #[test]
    fn issue_20_early_payoff_overpayment_three_view_semi_monthly_and_4_mutation_killers() {
        use crate::calendar::DayCountConvention;
        use crate::dsi::{evaluate_dsi_three_view, DsiReamortInput, DsiReceipt};
        use crate::fixed_monthly::try_build_fixed_monthly_schedule;
        use crate::formal_proofs::{certify_servicing_loan, verify_servicing_report_invariants};
        use crate::rounding::RoundingMode;
        use crate::servicing::{
            evaluate_servicing_loan, AllocationStrategy, BillingModel, PaymentFrequency,
            ServicingBalanceMod, ServicingDeposit, ServicingLoanInput,
        };
        use crate::tila::{generate_tila_disclosure_dated, TilaPaymentRow};

        // 1. Issue #20 Bug 1: AMORTIZED early payoff reports borrower overpayment ($206.66) & ProofCertificate catches tampering
        let base_loan = ServicingLoanInput {
            id: "R19".into(),
            name: "Issue 20 Repro".into(),
            description: String::new(),
            start_date: "2026-01-01".into(),
            snapshot_date: "2026-03-15".into(),
            principal_cents: 1_000_000,
            annual_rate_bps: 1200,
            term_months: 12,
            term_extension_months: 0,
            origination_fee_cents: 0,
            billing_model: BillingModel::Amortized,
            allocation_strategy: AllocationStrategy::Fifo,
            convention: DayCountConvention::Thirty360,
            rounding_mode: RoundingMode::RoundHalfEven,
            custom_waterfall: vec![],
            rate_overrides: vec![],
            payment_overrides: vec![],
            balance_modifications: vec![],
            per_term_fees: vec![],
            deposits: vec![ServicingDeposit {
                id: "D1".into(),
                effective_date: "2026-02-01".into(),
                clearing_date: None,
                amount_cents: 1_040_000,
                channel: "ACH".into(),
                active: true,
                is_adhoc_refund: false,
                refunds: vec![],
                note: String::new(),
                ..Default::default()
            }],
            payment_frequency: PaymentFrequency::Monthly,
            interest_only_periods: 0,
            balloon_payment_cents: None,
            rate_floor_bps: None,
            rate_cap_bps: None,
            skipped_periods: vec![],
            due_date_overrides: vec![],
            convert_excess_to_principal: false,
            pre_bill_days: 0,
            ..Default::default()
        };
        // 1. Issue #20 + #30: AMORTIZED early payoff settles ON payment date (2026-02-01):
        //    payoff on 2026-02-01 = $10,000 principal + $100 M1 interest = $10,100 -> exact $300.00 overpayment
        //    (does NOT re-accrue interest between 2026-02-01 and snapshot 2026-03-15!), and ProofCertificate catches tampering.
        let early_rep = evaluate_servicing_loan(&base_loan).unwrap();
        assert_eq!(early_rep.summary.payoff_quote_cents, 0);
        assert!(early_rep.highlights.is_paid_in_full);
        assert_eq!(early_rep.highlights.paid_off_date.as_deref(), Some("2026-02-01"));
        assert_eq!(early_rep.summary.unallocated_overpayment_cents, 30_000);
        assert_eq!(early_rep.highlights.overpayment_cents, 30_000);
        assert!(early_rep.highlights.has_overpayment);
        assert_eq!(certify_servicing_loan(&base_loan).unwrap().status, "CERTIFIED");

        // Certificate tamper test: hiding borrower overpayment must fail INV_PAYOFF_CONSERVATION
        let mut tampered = early_rep.clone();
        tampered.summary.unallocated_overpayment_cents = 0;
        tampered.highlights.overpayment_cents = 0;
        let tam_cert = verify_servicing_report_invariants(&base_loan, &tampered).unwrap();
        assert_eq!(tam_cert.status, "INVARIANT_FAILED");
        assert!(!tam_cert.invariants.iter().find(|i| i.id == "INV_PAYOFF_CONSERVATION").unwrap().passed);

        // 2. Issue #20 Bug 2: evaluateDsiThreeView delinquency count matches evaluateServicingLoan after missed payments
        let sched = try_build_fixed_monthly_schedule(Ymd::new(2025, 1, 1).unwrap(), 1_000_000, 2400, 36).unwrap();
        for (missed, expected_late) in [
            (vec![3usize, 4], 2usize),
            (vec![3, 4, 5], 3),
            (vec![2, 3, 4, 5, 6, 7], 6),
        ] {
            let paid: Vec<DsiReceipt> = sched
                .schedule
                .iter()
                .take(12)
                .enumerate()
                .filter(|(idx, _)| !missed.contains(&(idx + 1)))
                .map(|(_, r)| DsiReceipt {
                    id: r.due_date.clone(),
                    date: r.due_date.clone(),
                    amount_cents: sched.regular_payment_cents,
                    ..Default::default()
                })
                .collect();
            let tv = evaluate_dsi_three_view(&DsiReamortInput {
                start_date: "2025-01-01".into(),
                as_of_date: "2026-01-15".into(),
                principal_cents: 1_000_000,
                annual_rate_bps: 2400,
                term_months: 36,
                convention: DayCountConvention::Actual365,
                rounding_mode: RoundingMode::RoundHalfEven,
                rate_changes: vec![],
                payments: paid.clone(),
                annual_rate_pct: None,
            })
            .unwrap();
            let mut srv_in = base_loan.clone();
            srv_in.start_date = "2025-01-01".into();
            srv_in.snapshot_date = "2026-01-15".into();
            srv_in.annual_rate_bps = 2400;
            srv_in.term_months = 36;
            srv_in.billing_model = BillingModel::DailySimpleInterest;
            srv_in.convention = DayCountConvention::Actual365;
            srv_in.deposits = paid
                .iter()
                .map(|p| ServicingDeposit {
                    id: p.id.clone(),
                    effective_date: p.date.clone(),
                    clearing_date: None,
                    amount_cents: p.amount_cents,
                    channel: "ACH".into(),
                    active: true,
                    is_adhoc_refund: false,
                    refunds: vec![],
                    note: String::new(),
                    ..Default::default()
                })
                .collect();
            let srv = evaluate_servicing_loan(&srv_in).unwrap();
            let srv_late = srv.bills.iter().filter(|b| b.days_past_due > 0).count();
            assert_eq!(srv_late, expected_late);
            assert_eq!(tv.delinquent_term_count, expected_late);
        }

        // 3. Issue #20 Bug 3 + MK3: SEMI_MONTHLY month-end anchoring (29th/30th/31st) & 15-day half-month spacing
        let mut semi_end = base_loan.clone();
        semi_end.start_date = "2026-01-31".into();
        semi_end.snapshot_date = "2026-01-31".into();
        semi_end.deposits.clear();
        semi_end.payment_frequency = PaymentFrequency::SemiMonthly;
        let semi_rep = evaluate_servicing_loan(&semi_end).unwrap();
        let got_dates: Vec<&str> = semi_rep.bills.iter().take(8).map(|b| b.due_date.as_str()).collect();
        assert_eq!(
            got_dates,
            vec![
                "2026-02-16",
                "2026-02-28",
                "2026-03-16",
                "2026-03-31",
                "2026-04-16",
                "2026-04-30",
                "2026-05-16",
                "2026-05-31",
            ]
        );
        let mut semi_first = semi_end.clone();
        semi_first.start_date = "2026-01-01".into();
        semi_first.snapshot_date = "2026-01-01".into();
        let semi_first_rep = evaluate_servicing_loan(&semi_first).unwrap();
        assert_eq!(semi_first_rep.bills[0].due_date, "2026-01-16");
        assert_eq!(semi_first_rep.bills[1].due_date, "2026-02-01");

        // 4. MK1: Monthly TILA APR month-end rule (2025-02-28 -> 2025-03-31 is 1.0 exact unit period, not 1 + 3/30)
        let mk_reg_rows = |dates: &[&str]| -> Vec<TilaPaymentRow> {
            dates
                .iter()
                .enumerate()
                .map(|(k, d)| TilaPaymentRow {
                    payment_number: (k + 1) as u32,
                    payment_date: (*d).into(),
                    payment_amount_cents: 90_000,
                    principal_cents: 0,
                    interest_cents: 0,
                    fees_cents: 0,
                    balance_cents: 0,
                })
                .collect()
        };
        let eom_dates = [
            "2025-03-31", "2025-04-30", "2025-05-31", "2025-06-30", "2025-07-31", "2025-08-31",
            "2025-09-30", "2025-10-31", "2025-11-30", "2025-12-31", "2026-01-31", "2026-02-28",
        ];
        let reg_dates = [
            "2025-02-01", "2025-03-01", "2025-04-01", "2025-05-01", "2025-06-01", "2025-07-01",
            "2025-08-01", "2025-09-01", "2025-10-01", "2025-11-01", "2025-12-01", "2026-01-01",
        ];
        let tila_eom = generate_tila_disclosure_dated(
            Ymd::new(2025, 2, 28).unwrap(),
            1_000_000,
            0,
            mk_reg_rows(&eom_dates),
            12.0,
        )
        .unwrap();
        let tila_reg = generate_tila_disclosure_dated(
            Ymd::new(2025, 1, 1).unwrap(),
            1_000_000,
            0,
            mk_reg_rows(&reg_dates),
            12.0,
        )
        .unwrap();
        assert!(
            (tila_eom.annual_percentage_rate_pct - tila_reg.annual_percentage_rate_pct).abs() < 0.01,
            "Month-end rule broken: EOM APR {:.4}% != regular monthly APR {:.4}%",
            tila_eom.annual_percentage_rate_pct,
            tila_reg.annual_percentage_rate_pct
        );

        // 5. MK2: Half-month TILA APR odd days divided by 15 (not 14): 2 payments of $5,500 on 2025-01-23 & 2025-02-08 (7 odd days)
        let semi_odd_rows = vec![
            TilaPaymentRow { payment_number: 1, payment_date: "2025-01-23".into(), payment_amount_cents: 550_000, principal_cents: 0, interest_cents: 0, fees_cents: 0, balance_cents: 0 },
            TilaPaymentRow { payment_number: 2, payment_date: "2025-02-08".into(), payment_amount_cents: 550_000, principal_cents: 0, interest_cents: 0, fees_cents: 0, balance_cents: 0 },
        ];
        let tila_semi_odd = generate_tila_disclosure_dated(
            Ymd::new(2025, 1, 1).unwrap(),
            1_000_000,
            0,
            semi_odd_rows,
            24.0,
        )
        .unwrap();
        // Exact Reg Z Appendix J root with f = 7/15: 550000/((1 + 7/15*i)*(1+i)) + 550000/((1 + 7/15*i)*(1+i)^2) = 1000000
        let i_semi = tila_semi_odd.annual_percentage_rate_pct / 100.0 / 24.0;
        let f_15 = 7.0 / 15.0;
        let pv_15 = 550_000.0 / ((1.0 + f_15 * i_semi) * (1.0 + i_semi))
            + 550_000.0 / ((1.0 + f_15 * i_semi) * (1.0 + i_semi).powi(2));
        assert!(
            (pv_15 - 1_000_000.0).abs() < 25.0,
            "Semi-monthly odd-day divisor must be 15 (PV residual={:.2}, APR={:.4}%)",
            pv_15 - 1_000_000.0,
            tila_semi_odd.annual_percentage_rate_pct
        );

        // 6. MK4: Bill-building loop must charge $0 interest during zero-balance intervals (servicing.rs#L585)
        let mut zero_bal_bill_loan = base_loan.clone();
        zero_bal_bill_loan.start_date = "2025-01-01".into();
        zero_bal_bill_loan.snapshot_date = "2025-02-01".into();
        zero_bal_bill_loan.principal_cents = 100_000;
        zero_bal_bill_loan.billing_model = BillingModel::DailySimpleInterest;
        zero_bal_bill_loan.convention = DayCountConvention::Actual365;
        zero_bal_bill_loan.deposits.clear();
        zero_bal_bill_loan.balance_modifications = vec![
            ServicingBalanceMod {
                id: "M0".into(),
                effective_date: "2025-01-01".into(),
                amount_cents: -100_000,
                reason: "Zero out".into(),
                ..Default::default()
            },
            ServicingBalanceMod {
                id: "M1".into(),
                effective_date: "2025-01-20".into(),
                amount_cents: 50_000,
                reason: "Re-advance".into(),
                ..Default::default()
            },
        ];
        let zb_rep = evaluate_servicing_loan(&zero_bal_bill_loan).unwrap();
        // 12 days (2025-01-20..2025-02-01) on $500 at 12% Actual/365 = 197 cents (NOT 31 days = 510 cents)
        assert_eq!(zb_rep.bills[0].scheduled_interest_cents, 197);
    }
}
