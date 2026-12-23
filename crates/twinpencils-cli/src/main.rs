//! Native backend binary sharing the exact `twinpencils-core` crate compiled into browser WASM.
//! Usage:
//!   twinpencils-cli conformance                 Run all 30 golden installment fixtures + fixed-monthly cases
//!   twinpencils-cli benchmark [count]           Verify N synthetic loans natively (default: 10000)
//!   twinpencils-cli calculate <date> <p> <bps> <term>

use twinpencils_core::date::Ymd;
use twinpencils_core::fixed_monthly::{
    calculate_fixed_monthly_value, try_build_fixed_monthly_schedule,
};
use twinpencils_core::transaction_log::validate_transaction_log;
use twinpencils_core::verify::{verify_portfolio, Loan, LoanCase, LoanPayment, Posting, SeedEvidence};
use serde_json::Value;
use std::collections::HashMap;
use std::env;
use std::fs;
use std::path::PathBuf;
use std::process;
use std::time::Instant;

fn sample_templates() -> (Vec<LoanCase>, Vec<LoanCase>) {
    let seeded = vec![
        LoanCase {
            loan: Loan {
                id: "LP-101".into(),
                loan_amount: 12_000.0,
                annual_interest_rate: 0.12,
                term: 12,
                start_date: "2025-01-01".into(),
                payments: vec![
                    LoanPayment { id: "P01".into(), date: "2025-02-01".into(), amount: 1066.19, principal_only: false },
                    LoanPayment { id: "P02".into(), date: "2025-03-01".into(), amount: 1066.19, principal_only: false },
                    LoanPayment { id: "P03".into(), date: "2025-04-01".into(), amount: 1066.19, principal_only: false },
                    LoanPayment { id: "P04".into(), date: "2025-05-01".into(), amount: 1066.19, principal_only: false },
                ],
                ..Default::default()
            },
            reported: HashMap::from([
                ("P01".into(), Posting { interest: 120.0, fees: 0.0, principal: 946.19, balance: 11053.81 }),
                ("P02".into(), Posting { interest: 120.0, fees: 0.0, principal: 946.19, balance: 10107.62 }),
                ("P03".into(), Posting { interest: 100.98, fees: 0.0, principal: 965.21, balance: 9142.41 }),
                ("P04".into(), Posting { interest: 91.33, fees: 0.0, principal: 974.86, balance: 8167.55 }),
            ]),
            seed: Some(SeedEvidence {
                payment_id: "P02".into(),
                field: "interest".into(),
                amount: 9.46,
                reason: "Seeded repeated month-1 interest".into(),
            }),
        },
        LoanCase {
            loan: Loan {
                id: "LP-102".into(),
                loan_amount: 6000.0,
                annual_interest_rate: 0.06,
                term: 12,
                start_date: "2025-01-01".into(),
                payments: vec![
                    LoanPayment { id: "P01".into(), date: "2025-02-01".into(), amount: 516.4, principal_only: false },
                    LoanPayment { id: "P02".into(), date: "2025-03-01".into(), amount: 516.4, principal_only: false },
                    LoanPayment { id: "P03".into(), date: "2025-04-01".into(), amount: 516.4, principal_only: false },
                    LoanPayment { id: "P04".into(), date: "2025-05-01".into(), amount: 516.4, principal_only: false },
                ],
                ..Default::default()
            },
            reported: HashMap::from([
                ("P01".into(), Posting { interest: 30.0, fees: 0.0, principal: 486.4, balance: 5513.6 }),
                ("P02".into(), Posting { interest: 27.57, fees: 0.0, principal: 488.83, balance: 5024.77 }),
                ("P03".into(), Posting { interest: 25.12, fees: 25.0, principal: 466.28, balance: 4558.49 }),
                ("P04".into(), Posting { interest: 22.67, fees: 0.0, principal: 493.73, balance: 4064.76 }),
            ]),
            seed: Some(SeedEvidence {
                payment_id: "P03".into(),
                field: "fees".into(),
                amount: 25.0,
                reason: "Seeded fee diversion".into(),
            }),
        },
        LoanCase {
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
            reported: HashMap::from([
                ("P01".into(), Posting { interest: 37.5, fees: 0.0, principal: 62.5, balance: 4937.5 }),
                ("P02".into(), Posting { interest: 0.0, fees: 0.0, principal: 337.26, balance: 4600.24 }),
                ("P03".into(), Posting { interest: 34.5, fees: 0.0, principal: 402.76, balance: 4197.48 }),
                ("P04".into(), Posting { interest: 31.48, fees: 0.0, principal: 405.78, balance: 3791.7 }),
                ("P05".into(), Posting { interest: 28.44, fees: 0.0, principal: 408.82, balance: 3382.88 }),
            ]),
            seed: None,
        },
    ];

    let mut clean = seeded.clone();
    clean[0].seed = None;
    clean[0].reported.insert("P02".into(), Posting { interest: 110.54, fees: 0.0, principal: 955.65, balance: 10098.16 });
    clean[0].reported.get_mut("P03").unwrap().balance = 9132.95;
    clean[0].reported.get_mut("P04").unwrap().balance = 8158.09;
    clean[1].seed = None;
    clean[1].reported.insert("P03".into(), Posting { interest: 25.12, fees: 0.0, principal: 491.28, balance: 4533.49 });
    clean[1].reported.get_mut("P04").unwrap().balance = 4039.76;
    (seeded, clean)
}

fn run_conformance(root: PathBuf) -> Result<(), String> {
    let t0 = Instant::now();
    let rules: Value = serde_json::from_str(
        &fs::read_to_string(root.join("products/fixed-installment/v1/rules.json")).map_err(|e| e.to_string())?,
    )
    .map_err(|e| e.to_string())?;
    let mut installment_pass = 0usize;
    for entry in fs::read_dir(root.join("reference-data/installments/v1/inputs")).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let fname = entry.file_name();
        let name = fname.to_string_lossy();
        if !name.ends_with(".json") {
            continue;
        }
        let input: Value = serde_json::from_str(&fs::read_to_string(entry.path()).map_err(|e| e.to_string())?)
            .map_err(|e| e.to_string())?;
        let expected: Value = serde_json::from_str(
            &fs::read_to_string(root.join("reference-data/installments/v1/expected").join(name.as_ref()))
                .map_err(|e| e.to_string())?,
        )
        .map_err(|e| e.to_string())?;
        let actual = validate_transaction_log(&input, &rules);
        if actual != expected {
            return Err(format!("Conformance mismatch on {}", name));
        }
        installment_pass += 1;
    }

    let mut fixed_pass = 0usize;
    for rel in ["contracts/fixed-monthly/v1/examples.json", "contracts/fixed-monthly/v1/errors.json"] {
        let cases: Vec<Value> =
            serde_json::from_str(&fs::read_to_string(root.join(rel)).map_err(|e| e.to_string())?)
                .map_err(|e| e.to_string())?;
        for c in cases {
            let actual = serde_json::to_value(calculate_fixed_monthly_value(&c["input"])).unwrap();
            if actual != c["expected"] {
                return Err(format!("Fixed-monthly mismatch on {} ({})", c["name"], rel));
            }
            fixed_pass += 1;
        }
    }

    let ms = t0.elapsed().as_secs_f64() * 1000.0;
    println!(
        "PASS twinpencils-cli native conformance: {installment_pass} installment fixtures + {fixed_pass} fixed-monthly cases verified bit-exact in {ms:.2} ms"
    );
    Ok(())
}

fn run_benchmark(count: usize) -> Result<(), String> {
    let (seeded, clean) = sample_templates();
    let cases: Vec<LoanCase> = (0..count)
        .map(|i| {
            let pool = if i % 15 < 2 { &seeded } else { &clean };
            let mut c = pool[i % pool.len()].clone();
            c.loan.id = format!("LP-{}", 101 + i);
            c
        })
        .collect();
    let t0 = Instant::now();
    let report = verify_portfolio(&cases, "2025-05-01")?;
    let secs = t0.elapsed().as_secs_f64();
    let ms = secs * 1000.0;
    let loans_per_sec = (count as f64 / secs).round() as u64;
    let receipts_per_sec = (report.totals.receipts as f64 / secs).round() as u64;
    println!(
        "BENCHMARK twinpencils-cli native: {} loans ({} receipts) verified in {:.2} ms | {} loans/s | {} receipts/s | flagged={} | affected=${:.2}",
        count, report.totals.receipts, ms, loans_per_sec, receipts_per_sec, report.flagged, report.affected
    );
    Ok(())
}

fn main() {
    let args: Vec<String> = env::args().collect();
    let cmd = args.get(1).map(|s| s.as_str()).unwrap_or("help");
    let res = match cmd {
        "conformance" => {
            let root = args
                .get(2)
                .map(PathBuf::from)
                .unwrap_or_else(|| env::current_dir().unwrap());
            run_conformance(root)
        }
        "eval-log" => {
            if args.len() < 3 {
                Err("Usage: twinpencils-cli eval-log <input.json> [rules.json]".into())
            } else {
                let input_path = PathBuf::from(&args[2]);
                let rules_path = args
                    .get(3)
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("products/fixed-installment/v1/rules.json"));
                (|| -> Result<(), String> {
                    let input_raw = fs::read_to_string(&input_path)
                        .map_err(|e| format!("Failed reading {}: {}", input_path.display(), e))?;
                    let rules_raw = fs::read_to_string(&rules_path)
                        .map_err(|e| format!("Failed reading {}: {}", rules_path.display(), e))?;
                    let input: Value = serde_json::from_str(&input_raw)
                        .map_err(|e| format!("Invalid input JSON: {}", e))?;
                    let rules: Value = serde_json::from_str(&rules_raw)
                        .map_err(|e| format!("Invalid rules JSON: {}", e))?;
                    let actual = validate_transaction_log(&input, &rules);
                    println!("{}", serde_json::to_string_pretty(&actual).unwrap());
                    Ok(())
                })()
            }
        }
        "benchmark" => {
            if args.len() > 3 {
                Err("Usage: twinpencils-cli benchmark [loan_count=10000]".into())
            } else if let Some(raw_count) = args.get(2) {
                match raw_count.parse::<usize>() {
                    Ok(count) if (1..=1_000_000).contains(&count) => run_benchmark(count),
                    _ => Err(format!(
                        "Invalid benchmark loan_count (expected integer 1..=1000000): {}",
                        raw_count
                    )),
                }
            } else {
                run_benchmark(10_000usize)
            }
        }
        "calculate" => {
            if args.len() != 6 {
                Err("Usage: twinpencils-cli calculate <YYYY-MM-DD> <principalCents> <annualRateBps> <termMonths>".into())
            } else {
                (|| -> Result<(), String> {
                    let d = Ymd::parse(&args[2]).ok_or_else(|| "Invalid startDate".to_string())?;
                    let p: i64 = args[3]
                        .parse()
                        .map_err(|_| format!("Invalid principalCents: {}", args[3]))?;
                    let bps: i64 = args[4]
                        .parse()
                        .map_err(|_| format!("Invalid annualRateBps: {}", args[4]))?;
                    let term: u32 = args[5]
                        .parse()
                        .map_err(|_| format!("Invalid termMonths: {}", args[5]))?;
                    let sched = try_build_fixed_monthly_schedule(d, p, bps, term)?;
                    println!("{}", serde_json::to_string_pretty(&sched).unwrap());
                    Ok(())
                })()
            }
        }
        _ => {
            println!("twinpencils-cli {} (native Rust binary powered by twinpencils-core)", env!("CARGO_PKG_VERSION"));
            println!("Commands:");
            println!("  conformance [repo_root]                        Verify all 30 golden fixtures + fixed-monthly cases");
            println!("  eval-log <input.json> [rules.json]             Evaluate one transaction-log.v1 file to JSON stdout");
            println!("  benchmark [loan_count=10000]                   Benchmark native portfolio verification throughput");
            println!("  calculate <date> <principalCents> <bps> <term> Print deterministic amortization schedule JSON");
            Ok(())
        }
    };
    if let Err(e) = res {
        eprintln!("ERROR: {}", e);
        process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cli_sample_templates_and_benchmark_verify_cleanly() {
        let (seeded, clean) = sample_templates();
        assert_eq!(seeded.len(), 3);
        assert_eq!(clean.len(), 3);
        let seeded_rep = verify_portfolio(&seeded, "2025-05-01").unwrap();
        assert_eq!(seeded_rep.flagged, 2);
        let clean_rep = verify_portfolio(&clean, "2025-05-01").unwrap();
        assert_eq!(clean_rep.flagged, 0);
        assert!(run_benchmark(5).is_ok());
    }

    #[test]
    fn cli_calculate_boundary_guards_fail_closed() {
        let d = Ymd::parse("2025-01-01").unwrap();
        let ok = try_build_fixed_monthly_schedule(d, 1_200_000, 1200, 12).unwrap();
        assert_eq!(ok.regular_payment_cents, 106_619);
        assert!(try_build_fixed_monthly_schedule(d, -100, 1200, 12).is_err());
        assert!(try_build_fixed_monthly_schedule(d, 1_200_000, 1200, 0).is_err());
        assert!(try_build_fixed_monthly_schedule(d, i64::MAX, 1200, 12).is_err());
    }
}
