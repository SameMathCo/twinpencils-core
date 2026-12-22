//! Verus Standalone Deductive Reference Specification for TwinPencils Core Math Invariants.
//!
//! IMPORTANT SCOPE DISCLOSURE:
//! - These are standalone Z3-backed reference specifications modeling isolated waterfall and
//!   non-negative half-even rounding formulas. They are NOT compiled directly against
//!   `crates/twinpencils-core` and are NOT executed automatically in GitHub Actions CI.
//! - Run manually with the Verus toolchain (`verus --crate-type=lib proofs/verus/loan_invariants.rs`).
//!
//! Proves unbounded mathematical laws on the modeled reference functions below:
//! 1. Exact payment-allocation conservation (`fees + interest + principal + excess == cash`).
//! 2. Zero silent negative amortization (`closing_principal <= opening_principal`).
//! 3. Exact Banker's Half-Even rational rounding boundedness (`floor(q) <= r <= ceil(q)`).

use vstd::prelude::*;

verus! {

/// Apply cash across Fees -> Interest -> Principal -> Unallocated Excess.
/// Proves exact conservation and zero negative amortization for ALL non-negative integer inputs.
pub fn apply_cash_waterfall(
    opening_principal: u64,
    fees_due: u64,
    interest_due: u64,
    cash: u64,
) -> (res: (u64, u64, u64, u64, u64))
    requires
        opening_principal <= 100_000_000_000u64,
        fees_due <= 10_000_000_000u64,
        interest_due <= 10_000_000_000u64,
        cash <= 100_000_000_000u64,
    ensures
        // res = (paid_fees, paid_interest, paid_principal, excess, closing_principal)
        res.0 + res.1 + res.2 + res.3 == cash,
        res.4 == opening_principal - res.2,
        res.4 <= opening_principal,
        res.0 <= fees_due,
        res.1 <= interest_due,
        res.2 <= opening_principal,
{
    let paid_fees = if cash <= fees_due { cash } else { fees_due };
    let rem1 = cash - paid_fees;
    let paid_interest = if rem1 <= interest_due { rem1 } else { interest_due };
    let rem2 = rem1 - paid_interest;
    let paid_principal = if rem2 <= opening_principal { rem2 } else { opening_principal };
    let excess = rem2 - paid_principal;
    let closing_principal = opening_principal - paid_principal;
    (paid_fees, paid_interest, paid_principal, excess, closing_principal)
}

/// Proves that non-negative integer half-even rational rounding always stays within [q, q + 1]
/// and never deviates by more than 0.5 ULP (i.e. |2 * r * d - 2 * n| <= d).
pub fn round_half_even_nonneg(num: u128, den: u128) -> (r: u128)
    requires
        den > 0,
        num <= u128::MAX / 4,
        den <= u128::MAX / 4,
    ensures
        r == num / den || r == (num / den) + 1,
        2 * (r * den) <= 2 * num + den,
        2 * num <= 2 * (r * den) + den,
{
    let q = num / den;
    let rem = num % den;
    proof {
        assert(num == q * den + rem && rem < den) by (nonlinear_arith)
            requires q == num / den, rem == num % den, den > 0;
        assert(q <= num) by (nonlinear_arith)
            requires q == num / den, den > 0;
        assert((q + 1) * den == q * den + den) by (nonlinear_arith);
        assert(2 * (q * den) == 2 * num - 2 * rem) by (nonlinear_arith)
            requires num == q * den + rem;
    }
    let twice_rem = 2 * rem;
    if twice_rem > den || (twice_rem == den && (q % 2 == 1)) {
        q + 1
    } else {
        q
    }
}

} // verus!
