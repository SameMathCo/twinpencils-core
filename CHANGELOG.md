# Changelog

All notable changes to `twinpencils-core`, `twinpencils-wasm`, `twinpencils-cli`, `@samemathco/twinpencils-core`, and `@samemathco/specs` are documented in this file.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- Minimum Supported Rust Version (`rust-version = "1.85"`) across all three crates.
- `CHANGELOG.md` and `ROADMAP.md` (documenting `v1` scope boundaries and `v0.2.0` consumer-lending roadmap).
- `cargo clippy --locked --workspace --all-targets -- -D warnings` enforcement in `ci-verify.yml`, with fast PR verification (<5 min) and full cross-OS Windows/macOS runs on `main` pushes.
- Tag-triggered `.github/workflows/release.yml` supporting OIDC trusted publishing (`--provenance`), version-agreement checks (`tag == Cargo.toml == package.json == coreVersion()`), and post-publish registry smoke verification.
- `.github/workflows/nightly-formal.yml` for nightly extended property testing and Kani formal proof checks.
- Rust unit test suites in `twinpencils-cli` and `twinpencils-wasm`, plus cross-engine parity and randomized property tests in `twinpencils-core`.
- Tractable, per-mode Kani proof harnesses in `crates/twinpencils-core/src/formal_proofs.rs`.

### Fixed
- Replaced hardcoded `"0.1.0"` banner in `twinpencils-cli` usage output with `env!("CARGO_PKG_VERSION")`.

## [0.1.1] - 2026-12-22

### Fixed
- **Servicing & `ProofCertificate` (#1, #2):** Fixed `evaluateServicingLoan` payoff dropping unpaid interest on deposits/refunds, implemented true `DAILY_SIMPLE_INTEREST` replay, split bill accrual day-by-day across mid-period rate/balance modifications, excluded future balance modifications from earlier `snapshotDate` views, and upgraded `certifyServicingLoan` to 7 independent runtime invariants (`INV_PAYOFF_CONSERVATION`, `INV_DSI_MODEL_CONSISTENCY`).
- **TILA / Reg Z Appendix J (#3):** Implemented exact dated Appendix J unit-period APR across all payment frequencies, computed disclosures strictly from origination terms (`12 CFR § 1026.4(c)(2)`, `§ 1026.17(b)`), and fixed Markdown label to `initial note rate`.
- **Fee Ledger (#4):** Added chronological accrual across missed periods through `asOf`, `unpaidInterestCents`, `unappliedCashCents`, proportional counterfactual replay for partial refunds/waivers, and corrected `graceDays` (`<=`) boundary.
- **DSI Three-View (#5):** Added `endingUnpaidInterestCents` and `PARTIAL` status so partial payments never mark terms `PAID` or drop unpaid interest; aligned due-date delinquency boundary to `p_end < as_of`.
- **Payment Timing & Federal Reserve Holidays (#6):** Switched timing allocation to interest-first matching `replayDsiLoan`, neutralized diagnostic wording, separated Federal Reserve Bank vs OPM federal office calendars (fixing 2026–2030 Sat-observed Fridays and pre-2021 Juneteenth), and added optional `customHolidays`.
- **API, WASM & Packaging (#7, #8, #9):** Added `#[serde(deny_unknown_fields)]`, strict `customWaterfall` validation, sub-basis-point rate precision in `verifyLoan`, extra-period rejection in `inferRoundingPolicy`, real JS `Error` (`JsError`) throws, dynamic `coreVersion()`, Node 22.12+/24+ CommonJS `require()` exports, `SECURITY.md`, PR-scoped CI concurrency, 26 mutation-killing tests, and Verus `nonlinear_arith` proof hints.
- Published `@samemathco/twinpencils-core@0.1.1` directly from CI run `51141246194` artifact; yanked `0.1.0` on crates.io and deprecated `0.1.0` and `0.0.0-stage` on npm.

## [0.1.0] - 2026-12-22 *(Yanked on crates.io / Deprecated on npm)*

- Initial Apache-2.0 public release of `twinpencils-core`, `twinpencils-wasm`, `twinpencils-cli`, `@samemathco/twinpencils-core`, and `@samemathco/specs`.
