# TwinPencils Core Roadmap & Scope Boundaries

This document tracks post-`v0.1.x` features (including items raised in [Issue #10](https://github.com/SameMathCo/twinpencils-core/issues/10)) and clarifies intentional `v1` scope boundaries.

## Already Shipped in `v0.1.1`
- **Dated Regulation Z Appendix J APR math** (`tila.rs`, used internally by `evaluateServicingLoan`) across monthly, semi-monthly, bi-weekly, weekly, quarterly, semi-annual, annual, and 4-week schedules.
- **Separate Federal Reserve Bank, Federal Office (OPM), and Custom holiday calendars** (`date.rs` + `customHolidays` in `timing.rs`).
- **Sub-basis-point rate precision in `verifyLoan` / `verifyPortfolio`** (`10^-9` scale, e.g., `0.07125` = `7.125%`).

## Intentional `v1` Design Boundaries (Not Bugs)
- **Frozen `v1` versioned contracts (`fixed-monthly.v1`, `transaction-log.v1`, `fee-ledger.v1`):** Term caps (`12` / `60` months) and 1st-of-month start-date rules are frozen by the published `@samemathco/specs@0.1.0` JSON Schemas and conformance suite. Broadening them requires `v2` contract versions rather than mutating `v1`. Use the general calculators (`calculateLoanSchedule`, `evaluateServicingLoan`, `replayDsiLoan`) for up to 360–600 months and arbitrary civil dates.
- **No bundled IANA `tzdata` inside the zero-dependency WASM kernel:** Shipping a multi-hundred-KB timezone database conflicts with keeping `@samemathco/twinpencils-core` compact and zero-dependency. Callers should resolve local civil offsets via standard host APIs (`Intl.DateTimeFormat` / `Temporal` / OS tzdb) and pass `ledgerTzOffsetMinutes`.

## Planned for `v0.2.0`+
1. **Standalone Dated APR API:** Expose `calculateDatedApr(advances, payments, frequency)` directly in Rust, WASM, and C ABI.
2. **DSI Level-Payment Solver:** Exact integer-cent payment solver over real civil due dates (including odd first periods).
3. **Sub-Basis-Point Rates Across Calculators:** Optional fractional-bps (`10^-6` / micro-bps) rate field in `v2` contracts without breaking `v1` `annualRateBps`.
4. **Versioned `v2` Schemas for Servicing & DSI:** Formal JSON Schemas (`servicing.v2`, `dsi.v2`) and external golden vector packs.
5. **Lifecycle Events:** Dedicated `charge_off`, `non_accrual`, and `returned_payment` (NSF/ACH return) event variants separate from refunds.
6. **Per-Day Rounding Mode & Accrual Segment Trail:** Optional daily-rounded DSI mode and structured accrual-segment breakdown (`[start, end, days, balance, rate, interest]`) for hand auditability.
7. **Batch Portfolio Endpoints & Cross-Language C ABI (Wave 2):** Native C ABI (`twinpencils-ffi`) unlocking Python, .NET, Java, and Go bindings, plus batch schedule/payoff calls.
