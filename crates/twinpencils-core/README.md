# twinpencils-core

Deterministic Rust financial calculation library with only two direct dependencies (`serde`, `serde_json`), compiling cleanly to native targets and WebAssembly.

## Modules

- `bigint`, `date` — arbitrary-precision unsigned integer arithmetic and proleptic Gregorian calendar dates (`Ymd`)
- `calendar` — 6 day-count conventions (`ACTUAL_ACTUAL`, `ACTUAL_360`, `ACTUAL_365`, `THIRTY_360`, `THIRTY_360_US`, `THIRTY_ACTUAL`), additivity checks, and payoff quotes
- `rounding` — 12 rounding modes, 4 residue policies, lifecycle simulation, and rounding-policy forensics
- `timing` — payment capture timestamps, cutoffs, US federal holidays, accrual conventions, and timing forensics
- `fixed_monthly` — `fixed-monthly.v1` strict contract and general fixed-rate schedules
- `transaction_log` — `transaction-log.v1` + `fixed-installment-rules.v1` fail-closed validator (`validation-result.v1`)
- `dsi` — Daily Simple Interest replay and 3-view DSI re-amortization
- `fee_ledger` — `fee-ledger.v1` policy-gated fee lifecycle and counterfactual retroactive phantom-interest audit
- `servicing` — multi-frequency, interest-only, balloon, rate-collar, override, deposit/refund, and time-travel servicing
- `tila` — Regulation Z / TILA disclosure and actuarial APR solver (`f64` bracketed bisection to `0.0001%`)
- `verify` — single-loan and portfolio variance verification (whole-cent USD inputs converted strictly to integer cents)
- `formal_proofs` — runtime 5-invariant check (`proof-certificate.v1`) and `#[cfg(kani)]` bounded model-checking harnesses

## Numeric Bounds & Checked Arithmetic

- `MAX_MONETARY_CENTS = 100_000_000_000_000` (`$1,000,000,000,000.00` = `$1T`) bounds monetary cent inputs on general calculators (`fixed-monthly.v1`, `transaction-log.v1`, and `fee-ledger.v1` enforce narrower contract caps).
- All fallible APIs use checked `i128`/`i64` arithmetic and 4-digit ISO year bounds (`0000..=9999`) so downstream crates compiled with `overflow-checks = false` fail closed with `Err(...)` (or `POLICY_BLOCKED` in `compare_fee_ledger` / `INVALID_INPUT` in `replay_fee_ledger`) instead of wrapping.
- Prefer `try_build_fixed_monthly_schedule`, `try_level_payment_cents`, `try_interest_cents_for_interval`, `try_dashboard_totals`, `Ymd::try_from_epoch_days`, `Ymd::try_add_months`, `Ymd::try_months_between`, and `generate_tila_disclosure_with_frequency` (`periods_per_year` in `(0, 366]`) for fallible error handling and explicit payment frequencies; legacy non-`Result` helpers (`build_fixed_monthly_schedule`, `level_payment_cents`, `monthly_interest_cents`, `interest_cents_for_interval`, `calculate_expected_fee_cents`, `dashboard_totals`, `Ymd::from_epoch_days`, `Ymd::add_months`, `Ymd::months_between`, `BigUint::sub`) panic rather than silently wrap on overflow or invalid bounds.
- Pre-v0.1 semantic correction (`D-17b`): `DsiThreeViewRow.re_amortized_per_diem_micro_cents` uses true micro-cents (`1_000_000` µ¢ = `1` cent = `10^-8` USD) with `ROUND_HALF_EVEN` rounding, active effective period rate (honoring `rate_changes`), and leap-year-aware basis (`366`/`365`) for `ACTUAL_ACTUAL`/`THIRTY_ACTUAL`, matching `PayoffQuoteReport.per_diem_micro_cents`. Earlier pre-release drafts scaled this field by `100` (centi-cents) with truncating division, hardcoded `365` basis, and initial `annual_rate_bps`.

## AI Agent Guidance & Contributing

- See [`llms.txt`](./llms.txt) for concise agent-readable API and unit rules.
- Contributions are welcome under Apache-2.0 (Inbound = Outbound; no separate CLA); see [`CONTRIBUTING.md`](./CONTRIBUTING.md).

## License & Notices

Licensed under the **Apache License, Version 2.0** ([`LICENSE`](./LICENSE)), subject to its redistribution conditions (Section 4), trademark exclusions (Section 6), and "AS IS" warranty/liability disclaimers (Sections 7–8). See [`NOTICE`](./NOTICE) and [`THIRD_PARTY_NOTICES.md`](./THIRD_PARTY_NOTICES.md). Does not constitute legal advice or third-party financial/regulatory certification.
