# 0007: `MONTHLY_ON_BALANCE` split whole periods share `1 / period_ppy`

- **Status:** accepted
- **Issues:** #211 (Small #3)
- **Models:** `MONTHLY_ON_BALANCE` only, for `ACTUAL_365`, `ACTUAL_ACTUAL`, `ACTUAL_360`, and `THIRTY_ACTUAL`

## The rule

When a whole standard `MONTHLY_ON_BALANCE` period `[p_start, p_due)` is split by days (due to a mid-period `BY_DAYS` extra principal payment, balance modification, rate change, suspension, refund, or hand-over), each sub-stretch `[a, b)` under `ACTUAL_365`, `ACTUAL_ACTUAL`, `ACTUAL_360`, or `THIRTY_ACTUAL` receives its exact day share of `1 / period_ppy`: `actual_days(a, b) / (actual_days(p_start, p_due) * period_ppy)`. Odd-length periods, `forced_by_days` transition periods, and post-maturity accruals continue using the loan's day-count `convention` directly.

## Where it comes from

Consistency with `MONTHLY_ON_BALANCE` whole-period billing (`1 / period_ppy` per standard period) and the conservation laws in [`docs/QA.md`](../QA.md):

- An unsplit whole month costs `1 / 12` of the annual rate; splitting it must not change the total (Law 4: `$1.00` extra never raises payoff; Law 5: no jump on a rate change; Law 2: `0¢` mid-month hand-over drift; Law 9: refund jump equals refunded amount).
- `ACTUAL_ACTUAL_ICMA`, `THIRTY_360`, and `THIRTY_360_US` already satisfy this property on whole months.

## Example, worked by hand

`$10,000.00` at 12%, 12 months from January 1, 2026 (`$888.49`), `MONTHLY_ON_BALANCE`, `ACTUAL_365`, February and March paid on time (`$8,415.14` left on March 1). March has `31` days.

- Without change: whole month = `$8,415.14 × 0.12 / 12 = $84.15` -> April 1 payoff `$8,499.29`.
- With `$1.00` extra principal on March 10 (`BY_DAYS`):
  - March 1 -> March 10 (`9` days): `$8,415.14 × 0.12 × 9 / (31 × 12) = $24.43`.
  - March 10 -> April 1 (`22` days): `$8,414.14 × 0.12 × 22 / (31 × 12) = $59.71`.
  - Total: `$84.14` -> April 1 payoff `$8,498.28` (`$1.01` saved, instead of raising payoff by `$0.61` under `9/365 + 22/365`).
- With rate raised from `12%` to `12.01%` on March 10 (`BY_DAYS`):
  - March 1 -> March 10 (`9` days @ `12%`): `$24.43`.
  - March 10 -> April 1 (`22` days @ `12.01%`): `$59.77`.
  - Total: `$84.20` (`+$0.05`, instead of `+$1.67`).

## Readings we rejected

| Reading | What it would give in the example | Why not |
|---|---|---|
| Use `actual_days / 365` inside a split whole month | `$1.00` extra on March 10 raises April 1 payoff by `$0.61`; `+0.01%` rate costs `+$1.67` | Violates Laws 4, 5, and 9 on 31-day and 28-day months |
| Force `WHOLE` on split months even when `BY_DAYS` is selected | Ignores mid-month extra principal and rate changes | Breaks `BY_DAYS` contract |

## What changes for existing loans

`MONTHLY_ON_BALANCE` loans using `ACTUAL_365`, `ACTUAL_ACTUAL`, `ACTUAL_360`, or `THIRTY_ACTUAL` when a whole standard period is split by days (extra principal `BY_DAYS`, mid-period rate/suspension change, balance mod, refund, or `creditUnusedDaysOnPayoff`). One synthetic test updates: `crates/twinpencils-core/tests/issues_47_to_60_suite.rs` (`MOB-PO` 15d of 28d Feb 15 -> Mar 15: `2271 -> 2467`, `462_847 -> 463_043`).

## Tests

`tests/reports/running-list-9.test.mjs`, `crates/twinpencils-core/tests/issues_209_210_211_suite.rs`, `scripts/ci/laws-on-every-event.test.mjs` (Laws 3 and 9 across all 5 conventions), and `ProofCertificateV1`.
