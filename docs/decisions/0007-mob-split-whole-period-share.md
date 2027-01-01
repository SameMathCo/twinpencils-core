# 0007: `MONTHLY_ON_BALANCE` split whole periods share `1 / period_ppy`

- **Status:** accepted
- **Issues:** #211 (Small #3), #216, #237, #262, #381 (Point 10)
- **Models:** `MONTHLY_ON_BALANCE` only, for `ACTUAL_365`, `ACTUAL_ACTUAL`, `ACTUAL_360`, and `THIRTY_ACTUAL` (all frequencies), `THIRTY_360` and `THIRTY_360_US` whenever `360 % period_ppy != 0` (weekly `52/yr`, bi-weekly `26/yr`, `#237`) or the anchored 30/360 length of the whole standard period differs from `360 / period_ppy` (such as uneven `SEMI_MONTHLY` pairs `[16, 31]` and `[1, 15]`), plus `ACTUAL_ACTUAL_ICMA` on semi-monthly (`24/yr`) periods (`#262`).

## The rule

When a **complete, non-suspended, non-waived** whole standard `MONTHLY_ON_BALANCE` period `[p_start, p_due]` is split by days (due to a mid-period `BY_DAYS` extra principal payment, balance modification, rate change, refund, or hand-over), each sub-stretch `[a, b)` under `ACTUAL_365`, `ACTUAL_ACTUAL`, `ACTUAL_360`, or `THIRTY_ACTUAL` — under `THIRTY_360` or `THIRTY_360_US` whenever `360 % period_ppy != 0` (weekly `52/yr` or bi-weekly `26/yr`, `#237`) or the anchored 30/360 length of `[p_start, p_due]` differs from `360 / period_ppy` (for example uneven `SEMI_MONTHLY` pairs `[16, 31]` or `[1, 15]`), or under `ACTUAL_ACTUAL_ICMA` when `period_ppy` is `24` (semi-monthly) (`#262`) — receives its exact day share of `1 / period_ppy`: `actual_days(a, b) / (actual_days(p_start, p_due) * period_ppy)`.

When `partialMonths` uses `periodLength: 'WHOLE'` together with `extraPrincipal: 'BY_DAYS'` and a complete, non-suspended, non-waived non-standard period (for example a moved `DUE_DATE` month) is split by extra principal, each sub-stretch likewise shares `1 / period_ppy` by actual days across all conventions (`#381` Point 10), so paying extra principal never raises a whole-period charge to raw day-count.

**Incomplete months** — mid-month payoffs, accrued-to-snapshot queries before `p_due`, unused-day payoff credits, pre-modify stubs, charge-offs, and any period containing an `ACCRUAL_SUSPEND` interval or `WAIVED` skip — use the loan's day-count `convention` directly (`1/30` of a month under `ACTUAL_360`, `1/365` of the year under `ACTUAL_365`, matching `docs/STANDARDS.md` `M-2` and `v0.15.1`). Odd-length periods, `forced_by_days` transition periods, and post-maturity accruals also continue using `convention` directly.

For lossless mid-month hand-off continuity when a split non-suspended whole period is handed off before `p_due`, `closingSnapshot` emits `currentPeriodPreSplitWholeShareInterestCents` whenever the whole-period day-share pre-split interest differs from `currentPeriodPreSplitInterestCents` (contract day count): post-handoff mid-month payoffs and newly suspended periods consume `currentPeriodPreSplitInterestCents`, while completing the non-suspended whole period consumes `currentPeriodPreSplitWholeShareInterestCents`.

## Where it comes from

Consistency with `MONTHLY_ON_BALANCE` whole-period billing (`1 / period_ppy` per standard period) and the conservation laws in [`docs/QA.md`](../QA.md):

- An unsplit whole month costs `1 / 12` of the annual rate; splitting it must not change the total (Law 4: `$1.00` extra never raises payoff; Law 5: no jump on a rate change; Law 2: `0¢` mid-month hand-over drift; Law 9: refund jump equals refunded amount).
- `ACTUAL_ACTUAL_ICMA` (except semi-monthly `24/yr`, where unequal 15/16-day spans inside a 31-day month cause `16/(31 * 12) > 1/24`, fixed in `#262`), and `THIRTY_360` / `THIRTY_360_US` on monthly (`30/360 = 1/12`) and equal-half semi-monthly (`15/360 = 1/24`) periods, already satisfy this property. Weekly (`7/360 != 1/52`), bi-weekly (`14/360 != 1/26`), and uneven semi-monthly (`[16, 31]` or `[1, 15]`, where anchored 30/360 period length differs from `15`) 30/360 periods require the day share above (`#237`).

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

`MONTHLY_ON_BALANCE` loans using `ACTUAL_365`, `ACTUAL_ACTUAL`, `ACTUAL_360`, or `THIRTY_ACTUAL` when a **complete, non-suspended** whole standard period is split by days (extra principal `BY_DAYS`, mid-period rate change, balance mod, or refund). Plain mid-month payoffs and accrued-to-snapshot queries where nothing else happens stay identical to `v0.15.1` (`#216`, `issues_47_to_60_suite.rs` `MOB-PO` remains `2_271¢` / `462_847¢`).

## Tests

`tests/reports/running-list-9.test.mjs`, `tests/reports/payoff-inside-a-month.test.mjs`, `conformance/standards/published-examples.test.mjs` (`M-2`), `crates/twinpencils-core/tests/integration/issues_209_210_211_suite.rs`, `scripts/ci/laws-on-every-event.test.mjs` (Laws 2, 3, and 9 across all 5 conventions), and `ProofCertificateV1`.
