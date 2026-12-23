# twinpencils-core

Deterministic Rust financial calculation library with only two direct dependencies (`serde`, `serde_json`), compiling cleanly to native targets and WebAssembly.

## Modules (`v0.2.3`)

- `bigint`, `date` — arbitrary-precision unsigned integer arithmetic (`BigUint`), proleptic Gregorian calendar dates (`Ymd`), and separate Federal Reserve Bank vs OPM federal office holiday calendars
- `calendar` — 7 day-count conventions (`ACTUAL_ACTUAL`, `ACTUAL_ACTUAL_ICMA` per-period anchored ICMA, `ACTUAL_360`, `ACTUAL_365`, `THIRTY_360` with due-day-aware Feb-EOM rule, `THIRTY_360_US` US/NASD Bond Basis with due-day-aware Feb-EOM rule, `THIRTY_ACTUAL`), sub-basis-point rate millionths (`resolve_rate_millionths`), additivity checks, and payoff quotes
- `rounding` — 12 rounding modes, 4 residue policies, lifecycle simulation, and rounding-policy forensics
- `timing` — payment capture timestamps, cutoffs, Federal Reserve vs OPM / custom holidays, accrual conventions, and timing forensics
- `fixed_monthly` — `fixed-monthly.v1` strict contract and general fixed-rate schedules
- `transaction_log` — `transaction-log.v1` + `fixed-installment-rules.v1` fail-closed validator (`validation-result.v1`)
- `dsi` — Daily Simple Interest replay (`DsiInterestRoundingRule::PerPayment` and `WithinBillingPeriod`, `due_day`, `opening_unpaid_interest_cents`, `DsiReceipt.principal_only`, `annual_rate_pct`, `AccrualStretchLine`) and 3-view DSI re-amortization
- `fee_ledger` — `fee-ledger.v1` policy-gated fee lifecycle and counterfactual retroactive phantom-interest audit
- `servicing` — full loan servicing across 3 billing models (`Amortized`, `DailySimpleInterest` with `PER_PAYMENT` due-date invariance & `WITHIN_BILLING_PERIOD`, and `MonthlyOnBalance` flexible amortization with loan-wide or per-deposit `early_payment_window_days`, `PartialMonthRule::{Whole, ByDays, Separate { period_length, extra_principal }}`, per-deposit `extra_principal_rule`, and `credit_unused_days_on_payoff` with `summary.unused_interest_credit_cents`), side-by-side method comparison (`compare_interest_methods`, `compare_interest_methods_from_json`), real-date level-payment solver (`solve_level_payment_on_dates`) + `contract_payment_cents`, sub-bp `annual_rate_pct`, multi-frequency, interest-only, balloon, rate collars, dated `fees` (`fees_count_toward_delinquency: false` default per FTC `16 CFR § 444.4`), dated `interest_adjustments` (`interest_adjustment_credit_to_principal`), 10 order-independent dated `changes` (`Skip` with distinct `NextPayments`/`NextBill`/`AtEnd`/`Waived`, `DueDate` with optional `due_day`, `Payment`, `Rate` incl. live chronological `Recalculate` & SCRA `ReduceByInterestSaved` + `until`, `Term` incl. live `Recalculate`, `AccrualSuspend`, `AccrualResume`, `Forgive` incl. charge-off freeze, `ReAge` with `move_missed_to_end`, `Cancel`), `0¢`-drift mid-life `opening` & `closing_snapshot` (incl. `remaining_principal_cents`, `scheduled_principal_cents`, rate/suspension state, `due_day`/ICMA anchor, past-maturity `next_due_date: ""`, and exact DSI rational carry), `WaterfallScope::AllDueBills`, `EarlyInstallmentRule::OnDueDate` across all 3 models (`held_until_due_date` & `summary.held_early_payments_cents`), per-deposit `apply_to`/`excess_to`/`returned_date`/`extra_principal_rule`, `small_balance_cents`, `summary.total_past_due_cents <= summary.payoff_quote_cents`, two-date `entered_date`/`as_known_on_date`, `accrual_lines`, projected payoff summary (`projected_payoff_date`, `projected_final_payment_cents`, `projected_remaining_payments`), daily payoff letters (`generate_payoff_schedule`), and error-isolated batch portfolios (`evaluate_servicing_portfolio`)
- `tila` — Regulation Z Appendix J `(b)(3)(iv)` & `(b)(5)` series-aware dated disclosure and actuarial APR solver (`f64` bracketed bisection to `0.0001%`, verified against all 18 published CFR single-advance examples)
- `verify` — single-loan and portfolio variance verification (`verify_loan`, `verify_portfolio`, `reconstruct_loan`) across `Amortized`, `DailySimpleInterest`, and `MonthlyOnBalance` (with `tolerance_cents`, optional `annual_rate_pct`, 0-payment loans, per-loan `errors[]`), plus exact-to-the-cent root-cause forensics (`explain_loan_differences`, `explain_portfolio_differences`)
- `formal_proofs` — runtime 7-invariant self-consistency verifier (`certify_servicing_loan`, `proof-certificate.v1`, `consistency_scope: "SELF_CONSISTENT_RUNTIME_INVARIANTS"`) independently reconciling all 3 billing models, plus offline `#[cfg(kani)]` bounded model-checking harnesses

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
