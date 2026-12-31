# twinpencils-core

Deterministic Rust financial calculation library with only two direct dependencies (`serde`, `serde_json`), compiling cleanly to native targets and WebAssembly.

## Modules (`v0.29.0`)

- `bigint`, `date` — arbitrary-precision unsigned integer arithmetic (`BigUint`), proleptic Gregorian calendar dates (`Ymd`), and separate Federal Reserve Bank vs OPM federal office holiday calendars
- `calendar` — 7 day-count conventions (`ACTUAL_ACTUAL`, `ACTUAL_ACTUAL_ICMA`, `ACTUAL_360`, `ACTUAL_365`, `THIRTY_360`, `THIRTY_360_US`, `THIRTY_ACTUAL`), sub-basis-point rate millionths (`resolve_rate_millionths`, `compare_calendars_with_rate_pct`, `calculate_payoff_quote_with_rate_pct`), additivity checks, and payoff quotes
- `rounding` — 12 rounding modes, 4 residue policies, lifecycle simulation (`annual_rate_pct`), and rounding-policy forensics (`infer_rounding_policy_with_rate_pct`)
- `timing` — payment capture timestamps, cutoffs, all 7 day-count conventions + `HolidayCalendar::{FederalReserve, FederalOfficeOpm}` + custom holidays + `annual_rate_pct`, accrual conventions, and timing forensics
- `fixed_monthly` — `fixed-monthly.v1` strict contract and general fixed-rate schedules (`try_build_fixed_monthly_schedule_with_rate_pct`, `try_level_payment_cents_millionths` up to 480 months)
- `transaction_log` — `transaction-log.v1` + `fixed-installment-rules.v1` fail-closed validator (`validation-result.v1`)
- `dsi` — Daily Simple Interest replay (`DsiInterestRoundingRule::PerPayment` and `WithinBillingPeriod`, `due_day`, `opening_unpaid_interest_cents`, `DsiReceipt.principal_only`, `annual_rate_pct`, `AccrualStretchLine`) and 3-view DSI re-amortization (`annual_rate_pct`)
- `fee_ledger` — `fee-ledger.v1` policy-gated fee lifecycle (`annual_rate_pct`) and counterfactual retroactive phantom-interest audit
- `servicing` — full loan servicing across 3 billing models (`Amortized` with real principal + `unearned_interest_paid_cents` + IO refresh/fee-pushed interest retention + post-payoff reopening + exact mid-period `split_period_mods`, `DailySimpleInterest`, `MonthlyOnBalance` with matching TILA & frequency-aware default `early_payment_window_days` + same-day `mob_day_state` invariance + post-payoff reopening + `is_whole_period` `BY_DAYS` period split), up to 40-year payment schedules (`480` monthly / `960` semi-monthly / `1,040` biweekly / `2,080` weekly), `first_due_date` / `due_day` / semi-monthly `due_days`, dynamic IO bills + `move_io_overpaid` + `recalculate_after_interest_only`, `ServicingFeeItem.{finance_charge, kind}`, `late_fee_rule` (`late_fees`, handoff past grace, returned-payment re-assessment, `bill_due_date`, `max_occurrences_per_period <= 1`), 13 same-day-combining `changes` (`AddToPrincipal`, `SetAside`, `Modify` + `modifications`, `ReAge.move_missed_to_end` default `true`, delayed `first_due_date` on `Rate`/`Term`, etc.), `0¢`-drift `opening` & `closing_snapshot`, `warnings` (incl. `PER_TERM_FEE_FINANCE_CHARGE_ASSUMED`, `RATE_CLAMPED_TO_FLOOR`, `RATE_CLAMPED_TO_CAP`, `OPENING_RATE_OVERRIDES_CONTRACT_RATE`, `FIRST_DUE_DATE_IGNORED`, `POST_PAYOFF_INTEREST_CREDIT`), bill-vs-trace interest split parity (#140), post-maturity accrual & `applyTo` guards (#141, #142), `include` projection + `ServicingPortfolioTotals`, `month_end_totals` / `month_end_portfolio_totals`, `split_between_owners`, `find_modification_terms`, `compare_interest_methods`, `generate_payoff_schedule`, and `evaluate_servicing_portfolio_values`
- `tila` — Regulation Z Appendix J `(b)(3)(iv)`, `(b)(4)(ii)`, `(b)(5)`, and `(c)(1)` twice-a-month series-aware dated disclosure and actuarial APR solver (`f64` bracketed bisection to `0.0001%`, verified against all 18 published CFR `(c)(1)–(c)(6)` single-advance examples plus `(b)(9)` and `(c)(7)(i)`)
- `verify` — single-loan and portfolio variance verification (`verify_loan`, `verify_portfolio`, `verify_servicing_loan_case`, `verify_loan_value`, `verify_portfolio_values`) accepting either simplified `Loan` or full `ServicingLoanInput` across all 3 billing models, plus expanded exact-to-the-cent root-cause forensics (`explain_loan_differences`, `explain_portfolio_differences`, collecting all `DAY_COUNT`/`ROUNDING_MODE` matches, `±31d` `PAYMENT_DATE`, `WRONG_RATE`, `RATE_CHANGE_MISSED`, `BOTH_ENDPOINTS_INCLUSIVE`, `DUPLICATE_PAYMENT`, `INTEREST_CAPITALIZED`)
- `formal_proofs` — runtime 7-invariant self-consistency verifier (`certify_servicing_loan`, `proof-certificate.v1`, `consistency_scope: "SELF_CONSISTENT_RUNTIME_INVARIANTS"`, `warning_count`, `skipped_checks`) independently reconciling all 3 billing models (incl. single-deposit MOB bill-vs-trace parity `#107`, `AT_END` skip loans `#117`, post-payoff MOB reopening `#135`, exact mid-period `split_period_mods` `#136`, and unconditional open-bills-to-exact-payoff replay incl. future `per_term_fees` `#108`/`#138`)

## Numeric Bounds & Checked Arithmetic

- `MAX_MONETARY_CENTS = 100_000_000_000_000` (`$1,000,000,000,000.00` = `$1T`) bounds monetary cent inputs on general calculators (`fixed-monthly.v1`, `transaction-log.v1`, and `fee-ledger.v1` enforce narrower contract caps).
- All fallible APIs use checked `i128`/`i64` arithmetic and 4-digit ISO year bounds (`0000..=9999`) so downstream crates compiled with `overflow-checks = false` fail closed with `Err(...)` (or `POLICY_BLOCKED` in `compare_fee_ledger` / `INVALID_INPUT` in `replay_fee_ledger`) instead of wrapping.
- Prefer `try_build_fixed_monthly_schedule`, `try_level_payment_cents`, `try_interest_cents_for_interval`, `try_interest_cents_exact`, `try_dashboard_totals`, `Ymd::try_from_epoch_days`, `Ymd::try_add_months`, `Ymd::try_months_between`, and `generate_tila_disclosure_dated` / `generate_tila_disclosure_with_frequency` (`periods_per_year` in `(0, 366]`) for fallible error handling; legacy non-`Result` helpers panic rather than silently wrap on overflow or invalid bounds.
- All `*micro_cents` outputs (`per_diem_micro_cents`, `re_amortized_per_diem_micro_cents`, `exact_interest_micro_cents`, `residue_micro_cents`) use true micro-cents (`1_000_000` µ¢ = `1` cent = `10^-8` USD).

## AI Agent Guidance & Contributing

- See [`llms.txt`](./llms.txt) for concise agent-readable API and unit rules.
- Full plain-text math spec (`docs/CALCULATION_SPEC.md`), integration recipes (`docs/INTEGRATION_GUIDE.md`), and `docs/llms-full.txt` live at `https://github.com/SameMathCo/twinpencils-core`.
- Contributions are welcome under Apache-2.0 (Inbound = Outbound; no separate CLA); see [`CONTRIBUTING.md`](./CONTRIBUTING.md).

## License & Notices

Licensed under the **Apache License, Version 2.0** ([`LICENSE`](./LICENSE)), subject to its redistribution conditions (Section 4), trademark exclusions (Section 6), and "AS IS" warranty/liability disclaimers (Sections 7–8). See [`NOTICE`](./NOTICE) and [`THIRD_PARTY_NOTICES.md`](./THIRD_PARTY_NOTICES.md). Does not constitute legal advice or third-party financial/regulatory certification.
