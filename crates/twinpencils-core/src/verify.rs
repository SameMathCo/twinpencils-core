//! Portfolio verification engine (`reconstruct_loan`, `verify_loan`, `verify_portfolio`, `dashboard_totals`)
//! using exact integer-cent FIFO reconstruction and per-receipt variance tracking.

use crate::date::Ymd;
use crate::fixed_monthly::monthly_interest_cents;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashMap, HashSet};

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LoanPayment {
    pub id: String,
    pub date: String,
    pub amount: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Loan {
    pub id: String,
    pub loan_amount: f64,
    pub annual_interest_rate: f64,
    pub term: u32,
    pub start_date: String,
    pub payments: Vec<LoanPayment>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Posting {
    pub interest: f64,
    pub fees: f64,
    pub principal: f64,
    pub balance: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SeedEvidence {
    pub payment_id: String,
    pub field: String,
    pub amount: f64,
    pub reason: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct LoanCase {
    pub loan: Loan,
    pub reported: HashMap<String, Posting>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<SeedEvidence>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct ReconstructedPayment {
    pub id: String,
    pub date: String,
    pub amount: f64,
    pub expected: Posting,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct FieldComparison {
    pub field: String,
    pub expected: f64,
    pub reported: f64,
    pub delta: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct VerifiedRow {
    pub id: String,
    pub date: String,
    pub amount: f64,
    pub comparisons: Vec<FieldComparison>,
    pub changes: Vec<FieldComparison>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerifiedLoan {
    pub loan: Loan,
    pub rows: Vec<VerifiedRow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_difference: Option<VerifiedRow>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub seed: Option<SeedEvidence>,
    pub ending_balance: FieldComparison,
    pub ending_balance_delta: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct GapHistoryPoint {
    pub month: String,
    pub gap: f64,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DashboardTotals {
    pub expected: f64,
    pub reported: f64,
    pub receipts: usize,
    pub received: f64,
    pub principal: f64,
    pub interest: f64,
    pub fees: f64,
    pub history: Vec<GapHistoryPoint>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortfolioReport {
    pub as_of: String,
    pub results: Vec<VerifiedLoan>,
    pub flagged: usize,
    pub affected: f64,
    pub totals: DashboardTotals,
}

fn usd_to_cents_with_limit(value: f64, name: &str, max_abs_cents: f64) -> Result<i64, String> {
    if !value.is_finite() {
        return Err(format!("{} needs a whole-cent USD amount", name));
    }
    let scaled = value * 100.0;
    let rounded = scaled.round();
    if (scaled - rounded).abs() > 1e-6 || rounded.abs() > max_abs_cents {
        return Err(format!(
            "{} needs a whole-cent USD amount within ±${:.0}",
            name,
            max_abs_cents / 100.0
        ));
    }
    Ok(rounded as i64)
}

fn usd_to_cents(value: f64, name: &str) -> Result<i64, String> {
    usd_to_cents_with_limit(value, name, crate::MAX_MONETARY_CENTS as f64)
}

/// Parses computed USD deltas or portfolio aggregates that may exceed ±$1T while remaining exact
/// IEEE-754 safe-integer cents (|cents| <= 2^53 - 1).
fn usd_to_cents_safe(value: f64, name: &str) -> Result<i64, String> {
    usd_to_cents_with_limit(value, name, 9_007_199_254_740_991.0)
}

fn cents_to_usd(cents: i64) -> f64 {
    (cents as f64) / 100.0
}

/// Reconstructs amortized FIFO bill allocations for a fixed-rate 30E/360 USD loan,
/// including split receipts across a single installment (e.g. $100.00 + $337.26).
pub fn reconstruct_loan(loan: &Loan, as_of: &str) -> Result<Vec<ReconstructedPayment>, String> {
    let current_date = Ymd::parse(as_of).ok_or_else(|| format!("Invalid asOf date: {}", as_of))?;
    let start_date = Ymd::parse(&loan.start_date).ok_or_else(|| format!("Invalid startDate: {}", loan.start_date))?;
    let principal_cents = usd_to_cents(loan.loan_amount, &loan.id)?;
    if principal_cents <= 0 {
        return Err(format!("{} needs a positive loan amount", loan.id));
    }
    if !loan.annual_interest_rate.is_finite() || loan.annual_interest_rate < 0.0 || loan.annual_interest_rate > 10.0 {
        return Err(format!("{} needs a finite non-negative annual interest rate", loan.id));
    }
    if loan.term == 0 || loan.term > 360 {
        return Err(format!("{} needs a positive term (1..360)", loan.id));
    }

    // Preserve sub-basis-point rates (e.g. 7.125% = 0.07125) at 10^-9 scale instead of rounding to whole bps
    let rate_nano = (loan.annual_interest_rate * 1_000_000_000.0).round() as i128;
    let exact_whole_bps = rate_nano % 100_000 == 0;
    let annual_rate_bps = (rate_nano / 100_000) as i64;

    // Build contractual monthly bills (30E/360 HALF_EVEN)
    let sched = if exact_whole_bps && start_date.day == 1 && loan.term <= 360 {
        crate::fixed_monthly::try_build_fixed_monthly_schedule_with_max_rate(
            start_date,
            principal_cents,
            annual_rate_bps,
            loan.term,
            100_000,
        )?
    } else {
        let pmt = if exact_whole_bps {
            crate::fixed_monthly::try_level_payment_cents(principal_cents, annual_rate_bps, loan.term)?
        } else if rate_nano == 0 {
            (principal_cents + loan.term as i64 - 1) / (loan.term as i64)
        } else {
            let r = loan.annual_interest_rate / 12.0;
            let n = loan.term as f64;
            let factor = (1.0 + r).powf(n);
            let raw = if factor.is_finite() {
                (principal_cents as f64) * (r * factor) / (factor - 1.0)
            } else {
                (principal_cents as f64) * r
            };
            if !raw.is_finite() || raw < 0.0 || raw > (i64::MAX as f64) {
                return Err("Level payment calculation overflowed finite bounds".into());
            }
            raw.round() as i64
        };
        let mut bal = principal_cents;
        let mut rows = Vec::with_capacity(loan.term as usize);
        let mut tot_int = 0i64;
        for p in 1..=loan.term {
            let int = if exact_whole_bps {
                monthly_interest_cents(bal, annual_rate_bps)
            } else {
                let num = (bal as i128)
                    .checked_mul(rate_nano)
                    .ok_or_else(|| "Sub-bp monthly interest overflow".to_string())?;
                crate::i128_to_i64_checked(
                    crate::rounding::round_rational(num, 12_000_000_000i128, crate::rounding::RoundingMode::RoundHalfEven),
                    "interestCents",
                )?
            };
            let prin = if p == loan.term { bal } else { (pmt - int).max(0).min(bal) };
            let payment_cents = crate::checked_add_i64(prin, int, "paymentCents")?;
            rows.push(crate::fixed_monthly::FixedMonthlyPeriod {
                period: p,
                due_date: start_date.add_months(p as i32, Some(start_date.day)).to_iso(),
                opening_cents: bal,
                interest_cents: int,
                principal_cents: prin,
                payment_cents,
                closing_cents: bal - prin,
            });
            tot_int = crate::checked_add_i64(tot_int, int, "totalInterestCents")?;
            bal -= prin;
        }
        let total_payment_cents = crate::checked_add_i64(principal_cents, tot_int, "totalPaymentCents")?;
        crate::fixed_monthly::FixedMonthlySchedule {
            version: "fixed-monthly.v1".into(),
            ok: true,
            currency: "USD".into(),
            regular_payment_cents: pmt,
            total_interest_cents: tot_int,
            total_payment_cents,
            schedule: rows,
        }
    };

    #[derive(Clone)]
    struct BillState {
        interest_rem: i64,
        fees_rem: i64,
        principal_rem: i64,
    }

    let mut bills: Vec<BillState> = sched
        .schedule
        .iter()
        .map(|row| BillState {
            interest_rem: row.interest_cents,
            fees_rem: 0,
            principal_rem: row.principal_cents,
        })
        .collect();

    // Sort deposits chronologically by effectiveDate (stable order preserves ties)
    let mut deposits: Vec<(Ymd, &LoanPayment, i64)> = Vec::with_capacity(loan.payments.len());
    for p in &loan.payments {
        let amt = usd_to_cents(p.amount, &format!("{}/{}", loan.id, p.id))?;
        if amt <= 0 {
            return Err(format!("{}/{} needs a positive payment", loan.id, p.id));
        }
        let eff = Ymd::parse(&p.date).ok_or_else(|| format!("{}/{} has invalid date", loan.id, p.id))?;
        if eff > current_date {
            return Err(format!("{}/{} is after {}", loan.id, p.id, as_of));
        }
        deposits.push((eff, p, amt));
    }
    deposits.sort_by_key(|(d, _, _)| *d);

    let mut balance_cents = principal_cents;
    let mut out = Vec::with_capacity(deposits.len());

    for (eff, p, amt_cents) in deposits {
        let mut remaining = amt_cents;
        let mut alloc_interest = 0i64;
        let mut alloc_fees = 0i64;
        let mut alloc_principal = 0i64;

        // FIFO across bills: Fees -> Interest -> Principal
        for bill in &mut bills {
            if remaining <= 0 {
                break;
            }
            if bill.fees_rem == 0 && bill.interest_rem == 0 && bill.principal_rem == 0 {
                continue;
            }
            let pay_fees = remaining.min(bill.fees_rem);
            bill.fees_rem -= pay_fees;
            alloc_fees += pay_fees;
            remaining -= pay_fees;

            let pay_int = remaining.min(bill.interest_rem);
            bill.interest_rem -= pay_int;
            alloc_interest += pay_int;
            remaining -= pay_int;

            let pay_prin = remaining.min(bill.principal_rem);
            bill.principal_rem -= pay_prin;
            alloc_principal += pay_prin;
            remaining -= pay_prin;
        }

        if remaining != 0 {
            return Err(format!("{}/{} has unapplied cash", loan.id, p.id));
        }
        balance_cents -= alloc_principal;
        out.push(ReconstructedPayment {
            id: p.id.clone(),
            date: eff.to_iso(),
            amount: cents_to_usd(amt_cents),
            expected: Posting {
                interest: cents_to_usd(alloc_interest),
                fees: cents_to_usd(alloc_fees),
                principal: cents_to_usd(alloc_principal),
                balance: cents_to_usd(balance_cents),
            },
        });
    }

    Ok(out)
}

pub fn verify_loan(case: &LoanCase, as_of: &str) -> Result<VerifiedLoan, String> {
    let mut ids = HashSet::new();
    for p in &case.loan.payments {
        ids.insert(p.id.as_str());
    }
    if ids.is_empty() || ids.len() != case.loan.payments.len() {
        return Err(format!("{} needs unique payment IDs", case.loan.id));
    }
    if case.reported.len() != ids.len() || ids.iter().any(|id| !case.reported.contains_key(*id)) {
        return Err(format!("{} needs one servicing record per payment", case.loan.id));
    }

    let replayed = reconstruct_loan(&case.loan, as_of)?;
    let mut rows = Vec::with_capacity(replayed.len());

    for payment in replayed {
        let actual = case
            .reported
            .get(&payment.id)
            .ok_or_else(|| format!("{} missing reported record for {}", case.loan.id, payment.id))?;
        let pairs = [
            ("interest", payment.expected.interest, actual.interest),
            ("fees", payment.expected.fees, actual.fees),
            ("principal", payment.expected.principal, actual.principal),
            ("balance", payment.expected.balance, actual.balance),
        ];
        let mut comparisons = Vec::with_capacity(4);
        let mut changes = Vec::new();
        for (field, exp, rep) in pairs {
            let exp_c = usd_to_cents(exp, &format!("{}/{} expected {}", case.loan.id, payment.id, field))?;
            let rep_c = usd_to_cents(rep, &format!("{}/{} {}", case.loan.id, payment.id, field))?;
            let delta = cents_to_usd(crate::checked_sub_i64(rep_c, exp_c, "comparison.delta")?);
            let comp = FieldComparison {
                field: field.into(),
                expected: cents_to_usd(exp_c),
                reported: cents_to_usd(rep_c),
                delta,
            };
            if rep_c != exp_c {
                changes.push(comp.clone());
            }
            comparisons.push(comp);
        }
        rows.push(VerifiedRow {
            id: payment.id,
            date: payment.date,
            amount: payment.amount,
            comparisons,
            changes,
        });
    }

    if rows.len() != ids.len() {
        return Err(format!("{} could not replay all payments", case.loan.id));
    }
    let first_idx = rows.iter().position(|r| !r.changes.is_empty());
    let first_difference = first_idx.map(|i| rows[i].clone());
    let ending_balance = rows
        .last()
        .unwrap()
        .comparisons
        .iter()
        .find(|c| c.field == "balance")
        .unwrap()
        .clone();

    let known_seed = match (&case.seed, first_idx) {
        (Some(seed), Some(idx)) if seed.amount > 0.0 && rows[idx].id == seed.payment_id => {
            let seed_c = usd_to_cents(seed.amount, "seed").unwrap_or(-1);
            rows[idx..].iter().enumerate().all(|(rel, row)| {
                let has_delta = |field: &str, target_c: i64| -> bool {
                    row.changes.iter().any(|c| {
                        c.field == field && (c.delta * 100.0).round() as i64 == target_c
                    })
                };
                if !has_delta("balance", seed_c) {
                    return false;
                }
                if rel > 0 {
                    return row.changes.len() == 1;
                }
                row.changes.len() == 3
                    && has_delta(&seed.field, seed_c)
                    && has_delta("principal", -seed_c)
            })
        }
        _ => false,
    };

    Ok(VerifiedLoan {
        loan: case.loan.clone(),
        rows,
        first_difference,
        seed: if known_seed { case.seed.clone() } else { None },
        ending_balance_delta: ending_balance.delta,
        ending_balance,
    })
}

/// Checked portfolio dashboard aggregation failing closed on i64 overflow or non-finite USD totals.
pub fn try_dashboard_totals(results: &[VerifiedLoan]) -> Result<DashboardTotals, String> {
    let mut movements: BTreeMap<String, i64> = BTreeMap::new();
    let mut expected_c = 0i64;
    let mut reported_c = 0i64;
    let mut receipts = 0usize;
    let mut received_c = 0i64;
    let mut principal_c = 0i64;
    let mut interest_c = 0i64;
    let mut fees_c = 0i64;

    for r in results {
        expected_c = crate::checked_add_i64(
            expected_c,
            usd_to_cents_safe(r.ending_balance.expected, "endingBalance.expected")?,
            "dashboard.expected",
        )?;
        reported_c = crate::checked_add_i64(
            reported_c,
            usd_to_cents_safe(r.ending_balance.reported, "endingBalance.reported")?,
            "dashboard.reported",
        )?;
        let mut previous = 0i64;
        for row in &r.rows {
            receipts += 1;
            received_c = crate::checked_add_i64(
                received_c,
                usd_to_cents_safe(row.amount, "row.amount")?,
                "dashboard.received",
            )?;
            if !row.date.is_ascii() || row.date.len() < 7 {
                return Err(format!("Invalid row date in dashboard_totals: {}", row.date));
            }
            let month = row.date[0..7].to_string();
            for line in &row.comparisons {
                let exp = usd_to_cents_safe(line.expected, "comparison.expected")?;
                match line.field.as_str() {
                    "principal" => {
                        principal_c = crate::checked_add_i64(principal_c, exp, "dashboard.principal")?;
                    }
                    "interest" => {
                        interest_c = crate::checked_add_i64(interest_c, exp, "dashboard.interest")?;
                    }
                    "fees" => {
                        fees_c = crate::checked_add_i64(fees_c, exp, "dashboard.fees")?;
                    }
                    "balance" => {
                        let gap_raw = usd_to_cents_safe(line.delta, "comparison.delta")?;
                        let gap = gap_raw
                            .checked_abs()
                            .ok_or_else(|| "dashboard.gap overflowed i64".to_string())?;
                        let diff = crate::checked_sub_i64(gap, previous, "dashboard.gapDelta")?;
                        let entry = movements.entry(month.clone()).or_insert(0);
                        *entry = crate::checked_add_i64(*entry, diff, "dashboard.monthMovement")?;
                        previous = gap;
                    }
                    _ => {}
                }
            }
        }
    }

    let mut running = 0i64;
    let mut history = Vec::with_capacity(movements.len());
    for (month, delta) in movements {
        running = crate::checked_add_i64(running, delta, "dashboard.runningGap")?;
        history.push(GapHistoryPoint {
            month,
            gap: cents_to_usd(running),
        });
    }

    Ok(DashboardTotals {
        expected: cents_to_usd(expected_c),
        reported: cents_to_usd(reported_c),
        receipts,
        received: cents_to_usd(received_c),
        principal: cents_to_usd(principal_c),
        interest: cents_to_usd(interest_c),
        fees: cents_to_usd(fees_c),
        history,
    })
}

pub fn dashboard_totals(results: &[VerifiedLoan]) -> DashboardTotals {
    try_dashboard_totals(results).expect("dashboard_totals arithmetic overflow")
}

pub fn verify_portfolio(cases: &[LoanCase], as_of: &str) -> Result<PortfolioReport, String> {
    let mut seen = HashSet::new();
    for entry in cases {
        if !seen.insert(entry.loan.id.as_str()) {
            return Err("Duplicate loan ID".into());
        }
    }
    let mut results = Vec::with_capacity(cases.len());
    let mut flagged = 0usize;
    let mut affected_c = 0i64;
    for entry in cases {
        let verified = verify_loan(entry, as_of)?;
        if verified.first_difference.is_some() {
            flagged += 1;
        }
        let delta_c = usd_to_cents_safe(verified.ending_balance_delta, "endingBalanceDelta")?
            .checked_abs()
            .ok_or_else(|| "portfolio.affected overflowed i64".to_string())?;
        affected_c = crate::checked_add_i64(affected_c, delta_c, "portfolio.affected")?;
        results.push(verified);
    }
    let totals = try_dashboard_totals(&results)?;
    Ok(PortfolioReport {
        as_of: as_of.into(),
        results,
        flagged,
        affected: cents_to_usd(affected_c),
        totals,
    })
}
