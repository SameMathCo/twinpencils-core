//! Runtime Invariant Certification (`proof-certificate.v1`) and Offline Kani Harnesses.
//!
//! Scope & Honesty Note (#28):
//! - `certify_servicing_loan` executes **runtime self-consistency & conservation checks** directly
//!   on the evaluated `crates/twinpencils-core` output (including independent payoff/accrual
//!   reconciliation and cross-verification against `replay_dsi_loan`). It proves that the library's
//!   accounting outputs are internally self-consistent and satisfy conservation laws; it does NOT
//!   independently certify external legal/contractual compliance, and does NOT run Kani or Verus
//!   SMT solvers at runtime.
//! - `#[cfg(kani)]` harnesses below are bounded model-checking proofs intended for manual offline
//!   execution via `cargo kani -p twinpencils-core` (not run in GitHub Actions CI).
//! - `proofs/verus/loan_invariants.rs` contains standalone Z3-backed reference specifications
//!   modeling isolated waterfall and rounding formulas (not compiled against this crate and not run in CI).

use crate::calendar::moved_period_takes_new_due_day;
use crate::date::Ymd;
use crate::servicing::{
    evaluate_servicing_loan, PaymentFrequency, ServicingEvaluationReport, ServicingLoanInput,
};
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
    /// `"CERTIFIED"` (self-consistent across all runtime conservation checks) or `"INVARIANT_FAILED"`.
    pub status: String,
    /// Explicit self-consistency indicator (`#28`): clarifies that runtime checks verify internal
    /// accounting/mathematical consistency rather than external contract compliance.
    #[serde(default)]
    pub consistency_scope: String,
    /// True iff all runtime invariant checks in `invariants` passed for this evaluation.
    /// Note: reflects runtime self-consistency verification on this loan, not an automated CI-run Kani/Verus proof.
    pub all_invariants_proved: bool,
    /// Number of non-fatal input warnings emitted by `evaluateServicingLoan` (#102).
    #[serde(default)]
    pub warning_count: usize,
    /// Independent verification checks skipped for this loan (empty when all ran) (#117).
    #[serde(default)]
    pub skipped_checks: Vec<String>,
    /// True iff the open-bills closure replay executed (or the loan is already paid in full) (#245).
    #[serde(default)]
    pub closure_checked: bool,
    pub core_version: String,
    pub invariants: Vec<FormalInvariantCheck>,
    pub engines: Vec<ProofEngineCapability>,
}

/// The two due days a twice-a-month loan starts with: `dueDays`, or the pair that follows from its first due date or start date.
pub(super) fn first_due_days(input: &ServicingLoanInput) -> [u8; 2] {
    let start = Ymd::parse(&input.start_date).map_or(1, |d| d.day);
    if let Some(op) = &input.opening {
        let next_due = Ymd::parse(&op.next_due_date);
        let day = op.due_day.or(input.due_day).or(next_due.map(|d| d.day)).unwrap_or(start);
        let day = next_due.map_or(day, |d| day.max(d.day));
        return op.due_days.or(input.due_days).unwrap_or_else(|| PaymentFrequency::default_semi_monthly_pair(day));
    }
    input.due_days.unwrap_or_else(|| {
        let first_due = input.first_due_date.as_deref().and_then(Ymd::parse);
        PaymentFrequency::default_semi_monthly_pair(first_due.map_or(start, |d| d.day))
    })
}

/// The due day every bill's period counts from, and the loan's own due day after the last bill.
/// A `DUE_DATE` change updates the loan's own due day permanently; a one-off `dueDateOverrides`
/// entry moves only that bill (and counts the next bill from the override day only if consecutive).
/// Under 30/360 a twice-a-month loan counts month ends by the later of its two due days (#201, #210).
pub(super) fn period_due_days(
    input: &ServicingLoanInput,
    dues: &[Ymd],
    onboarding: usize,
    first: u8,
    own: u8,
    moved: &std::collections::HashMap<Ymd, u8>,
) -> (Vec<u8>, u8) {
    let overridden: std::collections::HashSet<Ymd> = input
        .due_date_overrides
        .iter()
        .filter_map(|o| Ymd::parse(&o.due_date))
        .collect();
    let mut pair = first_due_days(input);
    let month_end = |day: u8, pair: [u8; 2]| input.payment_frequency.month_end_due_day(input.convention, day, pair);
    let (first, mut own) = (month_end(first, pair), month_end(own, pair));
    let mut cur = first;
    let mut days = Vec::with_capacity(dues.len());
    for (k, &due) in dues.iter().enumerate() {
        if k < onboarding {
            days.push(due.day);
        } else if let Some(&day) = moved.get(&due) {
            pair = PaymentFrequency::default_semi_monthly_pair(day);
            own = month_end(day, pair);
            // A due date moved to the end of February ends this period on the same day number the next one starts from (#201, #210, #215).
            days.push(if moved_period_takes_new_due_day(input.convention, due) { own } else { cur });
            cur = own;
        } else if overridden.contains(&due) {
            days.push(cur);
            cur = month_end(due.day, pair);
        } else {
            days.push(if k == onboarding { first } else { own });
            cur = own;
        }
    }
    (days, own)
}

/// Certify all runtime mathematical invariants on a `ServicingLoanInput` directly via the canonical Rust core.
pub fn certify_servicing_loan(input: &ServicingLoanInput) -> Result<ProofCertificateV1, String> {
    // `include` is a response-shaping filter, never a loan rule (#251): evaluate unfiltered internally.
    let mut full_input = input.clone();
    full_input.include = None;
    let report = evaluate_servicing_loan(&full_input)?;
    verify_servicing_report_invariants(&full_input, &report)
}

/// Independently verify all runtime mathematical invariants against a `ServicingLoanInput` and
/// `ServicingEvaluationReport`. Fails closed (`INVARIANT_FAILED`) if any accounting, payoff,
/// accrual, schedule, rounding, or calendar invariant is violated.
mod conservation;
mod invariants;
#[cfg(kani)]
mod kani_proofs;
mod payoff;
mod tila_and_accrual;

pub use self::conservation::verify_fixed_schedule_conservation;
pub use self::invariants::verify_servicing_report_invariants;

use self::conservation::verify_modify_frequency_monotonicity;
use self::payoff::verify_payoff_invariant;
use self::tila_and_accrual::{verify_daily_accrual_sanity, verify_tila_appendix_j};

/// Sums `unallocated_excess_cents` across active deposit traces applied as of the snapshot.
pub(super) fn sum_active_trace_overpayment(report: &ServicingEvaluationReport, err_msg: &str) -> Result<i64, String> {
    let mut trace_overpayment = 0i64;
    for t in report.deposit_traces.iter().filter(|t| t.active && t.applied_as_of_snapshot) {
        match trace_overpayment.checked_add(t.unallocated_excess_cents) {
            Some(v) => trace_overpayment = v,
            None => return Err(err_msg.into()),
        }
    }
    Ok(trace_overpayment)
}

trait AccrualSuspendedCheckExt {
    fn accrual_suspended_from_opening_check(&self) -> bool;
}

impl AccrualSuspendedCheckExt for ServicingLoanInput {
    fn accrual_suspended_from_opening_check(&self) -> bool {
        self.opening.as_ref().is_some_and(|o| o.accrual_suspended)
    }
}

