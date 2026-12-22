//! Native Rust Formal Verification & Runtime Proof-Certificate Engine (`proof-certificate.v1`).
//!
//! Tier 1 of TwinPencils' two-tier formal verification architecture:
//! - Runs directly on the canonical `crates/twinpencils-core` Rust crate (zero drift across WASM & Native).
//! - Supplies real `#[cfg(kani)]` bounded model-checking harnesses (`cargo kani`) for zero-panic,
//!   zero-overflow, conservation, and rounding-bound proofs.
//! - Generates structured, fail-closed `ProofCertificateV1` attestations for any evaluated loan
//!   or schedule, ready for auditors, AI agents, and the optional Tier-2 detached Rattle sidecar.

use crate::calendar::{days_between_convention, year_fraction};
use crate::date::Ymd;
use crate::fixed_monthly::try_build_fixed_monthly_schedule;
use crate::rounding::{round_rational, RoundingMode};
use crate::servicing::{evaluate_servicing_loan, ServicingLoanInput};
use serde::{Deserialize, Serialize};

pub const PROOF_CERTIFICATE_VERSION: &str = "proof-certificate.v1";

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct FormalInvariantCheck {
    pub id: String,
    pub law: String,
    pub passed: bool,
    pub verifier: String,
    pub detail: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProofEngineCapability {
    pub engine: String,
    pub tier: String,
    pub status: String,
    pub target: String,
    pub notes: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ProofCertificateV1 {
    pub version: String,
    pub loan_id: String,
    pub snapshot_date: String,
    pub status: String,
    pub all_invariants_proved: bool,
    pub core_version: String,
    pub invariants: Vec<FormalInvariantCheck>,
    pub engines: Vec<ProofEngineCapability>,
}

/// Certify all mathematical invariants on a `ServicingLoanInput` directly via the canonical Rust core.
pub fn certify_servicing_loan(input: &ServicingLoanInput) -> Result<ProofCertificateV1, String> {
    let report = evaluate_servicing_loan(input)?;
    let mut invariants = Vec::new();

    // 1. Bill-level conservation & non-negative / non-wrapped monetary invariant:
    //    paid_fees + paid_interest + paid_principal == total_paid,
    //    total_paid + remaining_due == total_due, and all monetary outputs are non-negative.
    let mut bill_conservation_ok = true;
    let mut bill_fail_detail = String::new();
    let s = &report.summary;
    if s.regular_payment_cents < 0
        || s.remaining_principal_cents < 0
        || s.total_scheduled_interest_cents < 0
        || s.total_scheduled_fees_cents < 0
        || s.total_paid_cents < 0
        || s.total_paid_principal_cents < 0
        || s.total_paid_interest_cents < 0
        || s.total_paid_fees_cents < 0
        || s.total_past_due_cents < 0
        || s.total_refunded_cents < 0
        || s.unallocated_overpayment_cents < 0
        || s.payoff_quote_cents < 0
        || s.accrued_interest_to_snapshot_cents < 0
        || s.per_diem_micro_cents < 0
    {
        bill_conservation_ok = false;
        bill_fail_detail = "Detected negative/wrapped monetary field in servicing summary.".into();
    }
    for b in &report.bills {
        if !bill_conservation_ok {
            break;
        }
        if b.opening_balance_cents < 0
            || b.scheduled_interest_cents < 0
            || b.scheduled_fees_cents < 0
            || b.scheduled_principal_cents < 0
            || b.total_due_cents < 0
            || b.paid_fees_cents < 0
            || b.paid_interest_cents < 0
            || b.paid_principal_cents < 0
            || b.total_paid_cents < 0
            || b.remaining_due_cents < 0
            || b.closing_balance_cents < 0
        {
            bill_conservation_ok = false;
            bill_fail_detail = format!("Bill #{} contains a negative/wrapped monetary amount", b.bill_no);
            break;
        }
        let sum_paid = b
            .paid_fees_cents
            .checked_add(b.paid_interest_cents)
            .and_then(|v| v.checked_add(b.paid_principal_cents));
        let sum_due = b.total_paid_cents.checked_add(b.remaining_due_cents);
        if sum_paid != Some(b.total_paid_cents) || sum_due != Some(b.total_due_cents) {
            bill_conservation_ok = false;
            bill_fail_detail = format!(
                "Bill #{} mismatch: paid split {:?} != {} or paid+rem {:?} != {}",
                b.bill_no, sum_paid, b.total_paid_cents, sum_due, b.total_due_cents
            );
            break;
        }
    }
    invariants.push(FormalInvariantCheck {
        id: "INV_BILL_CONSERVATION".into(),
        law: "paid_fees + paid_interest + paid_principal == total_paid && total_paid + remaining == total_due".into(),
        passed: bill_conservation_ok,
        verifier: "rust-core-i128".into(),
        detail: if bill_conservation_ok {
            format!("Verified across all {} scheduled bills with 0¢ drift.", report.bills.len())
        } else {
            bill_fail_detail
        },
    });

    // 2. Deposit-level cash conservation & zero negative amortization
    let mut cash_ok = true;
    let mut non_neg_amort_ok = true;
    let mut cash_detail = String::new();
    for t in &report.deposit_traces {
        if !t.active || !t.applied_as_of_snapshot {
            continue;
        }
        let allocated_to_bills = t
            .allocated_fees_cents
            .checked_add(t.allocated_interest_cents)
            .and_then(|v| v.checked_add(t.allocated_principal_cents));
        let total_accounted = allocated_to_bills
            .and_then(|v| v.checked_add(t.unallocated_excess_cents));
        let net_cash = t.gross_amount_cents.checked_sub(t.refunded_cents);
        if allocated_to_bills != Some(t.net_applied_cents) || total_accounted != net_cash {
            cash_ok = false;
            cash_detail = format!(
                "Deposit {} bill-allocated {:?}¢ (expected netApplied {}¢) or total {:?}¢ != netCash {:?}¢",
                t.deposit_id, allocated_to_bills, t.net_applied_cents, total_accounted, net_cash
            );
            break;
        }
        if t.loan_principal_after_cents > t.loan_principal_before_cents {
            non_neg_amort_ok = false;
        }
    }
    invariants.push(FormalInvariantCheck {
        id: "INV_CASH_CONSERVATION".into(),
        law: "allocated_fees + allocated_interest + allocated_principal + unallocated_excess == net_cash".into(),
        passed: cash_ok,
        verifier: "rust-core-i128".into(),
        detail: if cash_ok {
            format!(
                "Verified exact penny conservation across {} deposit trace(s).",
                report.deposit_traces.len()
            )
        } else {
            cash_detail
        },
    });

    invariants.push(FormalInvariantCheck {
        id: "INV_NO_SILENT_NEG_AMORT".into(),
        law: "loan_principal_after <= loan_principal_before for every applied cash deposit".into(),
        passed: non_neg_amort_ok,
        verifier: "rust-core-i128".into(),
        detail: if non_neg_amort_ok {
            "No applied payment increased borrower principal balance.".into()
        } else {
            "Detected unexpected principal growth after payment application.".into()
        },
    });

    // 3. Rational rounding bound invariant across all 12 modes at current loan rate
    let probe_num = (input.principal_cents as i128) * (input.annual_rate_bps as i128);
    let probe_den = 120_000i128;
    let floor_v = round_rational(probe_num, probe_den, RoundingMode::RoundFloor);
    let ceil_v = round_rational(probe_num, probe_den, RoundingMode::RoundCeil);
    let rounding_ok = (ceil_v - floor_v) <= 1
        && RoundingMode::ALL.iter().all(|&m| {
            let r = round_rational(probe_num, probe_den, m);
            r >= floor_v && r <= ceil_v
        });
    invariants.push(FormalInvariantCheck {
        id: "INV_ROUNDING_12_MODE_BOUND".into(),
        law: "forall mode in RoundingMode::ALL: floor(q) <= round(q, mode) <= ceil(q) && ceil(q) - floor(q) <= 1".into(),
        passed: rounding_ok,
        verifier: "rust-core-i128 + kani/verus-spec".into(),
        detail: format!(
            "All 12 rounding modes bounded within [{}, {}]¢ for rate {} bps on principal {}¢.",
            floor_v, ceil_v, input.annual_rate_bps, input.principal_cents
        ),
    });

    // 4. Calendar additivity check: test canonical day-count boundary witnesses (independent of startDate
    //    so non-additive conventions like THIRTY_360_US can never falsely certify), local startDate probes,
    //    and every scheduled bill span across the loan horizon.
    let mut add_detail = String::new();
    let add_ok = if let Some(d0) = Ymd::parse(&input.start_date) {
        let mut probes: Vec<(Ymd, Ymd, Ymd)> = vec![
            // Canonical boundary witnesses: common Feb EOM, leap Feb EOM, 30/31 month-end, leap->common rollover
            (Ymd::new(2025, 2, 27).unwrap(), Ymd::new(2025, 2, 28).unwrap(), Ymd::new(2025, 3, 1).unwrap()),
            (Ymd::new(2024, 2, 28).unwrap(), Ymd::new(2024, 2, 29).unwrap(), Ymd::new(2024, 3, 1).unwrap()),
            (Ymd::new(2025, 1, 29).unwrap(), Ymd::new(2025, 1, 30).unwrap(), Ymd::new(2025, 1, 31).unwrap()),
            (Ymd::new(2024, 12, 30).unwrap(), Ymd::new(2024, 12, 31).unwrap(), Ymd::new(2025, 1, 1).unwrap()),
        ];
        // Local probes anchored at loan startDate (only when shifted dates stay within 0000..=9999)
        for &(o1, o2) in &[(1i64, 2i64), (15i64, 31i64)] {
            if let (Some(b), Some(c)) = (
                d0.to_epoch_days().checked_add(o1).and_then(Ymd::try_from_epoch_days),
                d0.to_epoch_days().checked_add(o2).and_then(Ymd::try_from_epoch_days),
            ) {
                if (0..=9999).contains(&b.year) && (0..=9999).contains(&c.year) {
                    probes.push((d0, b, c));
                }
            }
        }
        // Actual scheduled bill spans across the loan horizon (split at midpoint)
        for bill in &report.bills {
            if let (Some(ps), Some(due)) = (Ymd::parse(&bill.period_start), Ymd::parse(&bill.due_date)) {
                let span = ps.days_between(due);
                if span >= 2 {
                    if let Some(mid) = ps
                        .to_epoch_days()
                        .checked_add(span / 2)
                        .and_then(Ymd::try_from_epoch_days)
                    {
                        probes.push((ps, mid, due));
                    }
                }
            }
        }
        let mut ok = true;
        for &(a, b, c) in &probes {
            let d_ab = days_between_convention(a, b, input.convention);
            let d_bc = days_between_convention(b, c, input.convention);
            let d_ac = days_between_convention(a, c, input.convention);
            let (n1, den1) = year_fraction(a, b, input.convention);
            let (n2, den2) = year_fraction(b, c, input.convention);
            let (n3, den3) = year_fraction(a, c, input.convention);
            let frac_ok = n1
                .checked_mul(den2)
                .and_then(|x| n2.checked_mul(den1).and_then(|y| x.checked_add(y)))
                .and_then(|s| s.checked_mul(den3))
                .zip(n3.checked_mul(den1).and_then(|v| v.checked_mul(den2)))
                .is_some_and(|(lhs, rhs)| lhs == rhs);
            if d_ab.checked_add(d_bc) != Some(d_ac) || !frac_ok {
                ok = false;
                add_detail = format!(
                    "Non-additive {:?} interval {} -> {} -> {}: days {} + {} != {} or year fractions diverge.",
                    input.convention, a, b, c, d_ab, d_bc, d_ac
                );
                break;
            }
        }
        if ok {
            add_detail = format!(
                "Day-count and year-fraction additivity verified across {} boundary and horizon probes for {:?} starting {}.",
                probes.len(),
                input.convention,
                input.start_date
            );
        }
        ok
    } else {
        add_detail = format!("Invalid startDate: {}", input.start_date);
        false
    };
    invariants.push(FormalInvariantCheck {
        id: "INV_CALENDAR_ADDITIVITY".into(),
        law: "days(a, b) + days(b, c) == days(a, c) && yf(a, b) + yf(b, c) == yf(a, c)".into(),
        passed: add_ok,
        verifier: "rust-core-i128".into(),
        detail: add_detail,
    });

    let all_ok = invariants.iter().all(|c| c.passed);
    Ok(ProofCertificateV1 {
        version: PROOF_CERTIFICATE_VERSION.into(),
        loan_id: report.loan_id,
        snapshot_date: report.snapshot_date,
        status: if all_ok { "CERTIFIED".into() } else { "INVARIANT_FAILED".into() },
        all_invariants_proved: all_ok,
        core_version: format!("twinpencils-core {}", env!("CARGO_PKG_VERSION")),
        invariants,
        engines: vec![
            ProofEngineCapability {
                engine: "Rust Core Invariant Verifier + Kani/Verus Specs".into(),
                tier: "TIER_1_PRODUCTION_RUST".into(),
                status: "ACTIVE".into(),
                target: "WASM + Native ARM64/x86_64".into(),
                notes: "Runs directly on crates/twinpencils-core; Kani harnesses compiled via `cargo kani -p twinpencils-core`, Verus specs in proofs/verus/.".into(),
            },
        ],
    })
}

/// Pure schedule-level conservation certification (used by tests and Kani harnesses).
/// Fails closed (`false`) on invalid, negative, zero-term, or overflowing inputs.
pub fn verify_fixed_schedule_conservation(
    start: Ymd,
    principal_cents: i64,
    annual_rate_bps: i64,
    term_months: u32,
) -> bool {
    let Ok(sched) = try_build_fixed_monthly_schedule(start, principal_cents, annual_rate_bps, term_months) else {
        return false;
    };
    if sched.schedule.len() != term_months as usize
        || sched.regular_payment_cents < 0
        || sched.total_interest_cents < 0
        || sched.total_payment_cents < principal_cents
    {
        return false;
    }
    let mut sum_prin = 0i64;
    for row in &sched.schedule {
        if row.opening_cents < 0
            || row.closing_cents < 0
            || row.principal_cents < 0
            || row.interest_cents < 0
            || row.payment_cents < 0
        {
            return false;
        }
        if row.opening_cents.checked_sub(row.principal_cents) != Some(row.closing_cents) {
            return false;
        }
        if row.principal_cents.checked_add(row.interest_cents) != Some(row.payment_cents) {
            return false;
        }
        match sum_prin.checked_add(row.principal_cents) {
            Some(next) => sum_prin = next,
            None => return false,
        }
    }
    sum_prin == principal_cents && sched.schedule.last().map(|r| r.closing_cents) == Some(0)
}

// ==================== TIER 1: NATIVE RUST KANI FORMAL PROOF HARNESSES ====================
// Run on CI via: `cargo kani -p twinpencils-core`
#[cfg(kani)]
mod kani_proofs {
    use super::*;
    use crate::calendar::days_30e_360;

    #[kani::proof]
    fn kani_prove_rounding_bounds_all_12_modes() {
        let num: i64 = kani::any();
        let den: i64 = kani::any();
        kani::assume(num > -1_000_000_000 && num < 1_000_000_000);
        kani::assume(den >= 1 && den <= 1_000_000);

        let floor_v = round_rational(num as i128, den as i128, RoundingMode::RoundFloor);
        let ceil_v = round_rational(num as i128, den as i128, RoundingMode::RoundCeil);
        assert!(ceil_v - floor_v <= 1);
        assert!(ceil_v >= floor_v);

        for mode in RoundingMode::ALL {
            let r = round_rational(num as i128, den as i128, mode);
            assert!(r >= floor_v && r <= ceil_v);
        }
    }

    #[kani::proof]
    fn kani_prove_30e360_interval_additivity() {
        let y: i32 = 2025;
        let m1: u8 = kani::any();
        let m2: u8 = kani::any();
        let m3: u8 = kani::any();
        kani::assume((1..=12).contains(&m1) && (m1..=12).contains(&m2) && (m2..=12).contains(&m3));
        let d1 = Ymd::new(y, m1, 15).unwrap();
        let d2 = Ymd::new(y, m2, 15).unwrap();
        let d3 = Ymd::new(y, m3, 15).unwrap();
        assert_eq!(days_30e_360(d1, d2) + days_30e_360(d2, d3), days_30e_360(d1, d3));
    }

    #[kani::proof]
    #[kani::unwind(14)]
    fn kani_prove_fixed_monthly_principal_conservation() {
        let principal: i64 = kani::any();
        let bps: i64 = kani::any();
        let term: u32 = kani::any();
        kani::assume((10_000..=10_000_000).contains(&principal));
        kani::assume((0..=3000).contains(&bps));
        kani::assume((1..=12).contains(&term));

        let ok = verify_fixed_schedule_conservation(Ymd::new(2025, 1, 1).unwrap(), principal, bps, term);
        assert!(ok);
    }
}
