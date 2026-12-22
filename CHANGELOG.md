# Changelog

All notable changes to `twinpencils-core`, `twinpencils-wasm`, `twinpencils-cli`, `@samemathco/twinpencils-core`, and `@samemathco/specs` are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.1.3] - 2026-12-22

### Fixed
- **Amortized early-payoff overpayment conservation (#20):** When unearned future interest credit exceeds remaining principal on an early payoff, the full borrower credit difference is now reported in `summary.unallocatedOverpaymentCents` and `highlights.overpaymentCents` (never dropped), and independently enforced by `INV_PAYOFF_CONSERVATION` in `certifyServicingLoan`. Updated `INV_BILL_CONSERVATION` law text to document the paid-in-full bill-closure clause accurately.
- **DSI Three-View delinquency count after missed payments (#20):** Mark a term satisfied once its scheduled installment (`o_pmt`) has been received (matching `evaluateServicingLoan`), preventing borrowers who miss 2+ payments and resume from showing inflated delinquent term counts.
- **`SEMI_MONTHLY` month-end anchor stability (#20):** Anchor both monthly due dates directly to `start.day` (`start.day` and `start.day ± 15`), clamping only per target month so short months (e.g., February) never shift subsequent mid-month due dates.
- **Regression & mutation coverage (#20):** Added unit, WASM, and scaled property-test coverage for all three #20 fixes plus the 4 remaining mutation killers (monthly TILA APR month-end rule, half-month TILA odd-day divisor 15 vs 14, half-month 15-day spacing, and zero-balance bill interest).

## [0.1.2] - 2026-12-22 *(Yanked on crates.io / Deprecated on npm)*

### Added
- Scaled 7-family differential & property-based test suite (`crates/twinpencils-core/tests/property_scale_suite.rs`, 1,000 loans default / 10,000 loans via `TWINPENCILS_PROP_SCALE=10` with daily randomized `TWINPENCILS_PROP_SEED` in `nightly-formal.yml`).
- Golden test vectors for all 18 single-advance Regulation Z Appendix J `(c)` examples plus targeted regression tests killing all 13 remaining planted mutations (#18).
- Minimum Supported Rust Version (`rust-version = "1.85"`), `CHANGELOG.md`, `ROADMAP.md`, Clippy `-D warnings` CI gate, Rust unit tests in `twinpencils-cli` and `twinpencils-wasm`, and full-matrix OIDC `release.yml` workflow (#17).

### Fixed
- **Fee Ledger & Verify strictness (#14):** Added `#[serde(deny_unknown_fields)]` to all `fee_ledger.rs` and `verify.rs` input structs so misspelled optional rule caps/limits fail closed; fixed `retroactiveAudit` drift comparison to compare `endingPrincipal + unpaidInterest` so missed-month credits achieve `fullyRemediated: true`.
- **Servicing maturity, zero-balance accrual, amortized prepay, early payoff & semi-monthly (#15):**
  - Final bill now carries remaining DSI maturity balance (`totalPastDueCents` & `daysPastDue`) when late payments leave an unpaid balance at/past maturity.
  - Zero-balance accrual cursors now always advance across modifications in `servicing.rs` and `formal_proofs.rs` so balances added back after payoff accrue only from the re-advance date.
  - Amortized payoffs now credit unearned interest paid ahead across all bills due after `snapshotDate`, and early payoffs cleanly close all remaining bills (`remainingDueCents = 0`, `daysPastDue = 0`, `status = "PAID"`).
  - `SEMI_MONTHLY` schedules now use calendar half-months instead of fixed 15-day steps (eliminating year-end drift).
- **DSI Three-View (#16):** Allocated receipts FIFO to the oldest unpaid term (fixing late and catch-up borrowers marked delinquent) and accrued day-by-day between individual receipts within partial terms (matching `replayDsiLoan` bit-exact).
- **Kani & docs accuracy (#17, #18):** Covered all 12 rounding modes in bounded Kani harnesses with `--harness-timeout 120s`, corrected `README.md` / `ROADMAP.md` / `CHANGELOG.md` metadata, and replaced hardcoded `"0.1.0"` in `twinpencils-cli` usage output with `env!("CARGO_PKG_VERSION")`.

## [0.1.1] - 2026-12-22

### Fixed
- **Servicing & `ProofCertificate` (#1, #2):** Fixed `evaluateServicingLoan` payoff dropping unpaid interest on deposits/refunds, implemented true `DAILY_SIMPLE_INTEREST` replay, split bill accrual day-by-day across mid-period rate/balance modifications, excluded future balance modifications from earlier `snapshotDate` views, and upgraded `certifyServicingLoan` to 7 independent runtime invariants (`INV_BILL_CONSERVATION`, `INV_CASH_CONSERVATION`, `INV_NO_SILENT_NEG_AMORT`, `INV_PAYOFF_CONSERVATION`, `INV_SCHEDULE_CONSERVATION`, `INV_ROUNDING_12_MODE_BOUND`, `INV_CALENDAR_ADDITIVITY`).
- **TILA / Reg Z Appendix J (#3):** Implemented exact dated Appendix J unit-period APR across all payment frequencies, computed disclosures strictly from origination terms (`12 CFR § 1026.4(c)(2)`, `§ 1026.17(b)`), and fixed Markdown label to `initial note rate`.
- **Fee Ledger (#4):** Added chronological accrual across missed periods through `asOf`, `unpaidInterestCents`, `unappliedCashCents`, proportional counterfactual replay for partial refunds/waivers, and corrected `graceDays` (`<=`) boundary.
- **DSI Three-View (#5):** Added `endingUnpaidInterestCents` and `PARTIAL` status so partial payments never mark terms `PAID` or drop unpaid interest; aligned due-date delinquency boundary to `p_end < as_of`.
- **Payment Timing & Federal Reserve Holidays (#6):** Switched timing allocation to interest-first matching `replayDsiLoan`, neutralized diagnostic wording, separated Federal Reserve Bank vs OPM federal office calendars (fixing 2026–2030 Sat-observed Fridays and pre-2021 Juneteenth), and added optional `customHolidays`.
- **API, WASM & Packaging (#7, #8, #9):** Added `#[serde(deny_unknown_fields)]`, strict `customWaterfall` validation, sub-basis-point rate precision in `verifyLoan`, extra-period rejection in `inferRoundingPolicy`, real JS `Error` (`JsError`) throws, dynamic `coreVersion()`, Node 22.12+/24+ CommonJS `require()` exports, `SECURITY.md`, PR-scoped CI concurrency, 26 mutation-killing tests, and Verus `nonlinear_arith` proof hints.
- Published `@samemathco/twinpencils-core@0.1.1` directly from CI run `51141246194` artifact; yanked `0.1.0` on crates.io and deprecated `0.1.0` and `0.0.0-stage` on npm.

## [0.1.0] - 2026-12-22 *(Yanked on crates.io / Deprecated on npm)*

- Initial Apache-2.0 public release of `twinpencils-core`, `twinpencils-wasm`, `twinpencils-cli`, `@samemathco/twinpencils-core`, and `@samemathco/specs`.
