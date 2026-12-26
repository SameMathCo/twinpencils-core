# 0006: 30/360 month-end due dates count as day 30

- **Status:** accepted
- **Issues:** #201, #210, #215
- **Models:** all three (`DAILY_SIMPLE_INTEREST`, `MONTHLY_ON_BALANCE`, `AMORTIZED`) for `THIRTY_360` and `THIRTY_360_US`

## The rule

For a scheduled loan on `THIRTY_360` or `THIRTY_360_US`, a due date on the 31st counts as day 30. The last day of February counts as the loan's usual due day: day 30 for a loan due on the 30th or 31st, day 29 for the 29th, and day 28 for the 28th. A boundary date between two consecutive periods has one day number in both periods: loans due on the 31st follow **30E3/360** (FIX code 22, ISO `A013`), and loans due on the 29th or 30th follow **30E2/360** (FIX code 21, ISO `A012`). The rule that a due date moved to the last day of February switches the ending period to the new due day (`moved_period_takes_new_due_day`) applies **only** to `THIRTY_360` and `THIRTY_360_US`; `ACTUAL_ACTUAL_ICMA` continues measuring the transition period from the previous due day so a later date never costs less (`#215`). Standalone two-date quotes (`calculatePayoffQuote`, `compareCalendars`) and payments, changes, or payoffs on a 31st inside a period not ending on a 31st keep the **30/360 (SIA)** two-date rule (FIX code 2, which includes the February end-of-month rule — unlike US/NASD Bond Basis / FIX code 1, which has no February rule).

## Where it comes from

- [FIX day-count code set](https://fiximate.fixtrading.org/en/FIX.Latest/cds1950.html): 30E3/360 (code 22 / ISO `A013`) and 30E2/360 (code 21 / ISO `A012`).
- [Regulation Z, Appendix J (b)(3)(iv)](https://www.ecfr.gov/current/title-12/chapter-X/part-1026/appendix-Appendix%20J%20to%20Part%201026): "All months shall be considered equal."
- [Kansas official comment to K.S.A. 16a-2-103](https://www.ksrevisor.gov/statutes/chapters/ch16a/016a_002_0103.html): January 31 to February 28 is 30 days under 360/360.

## Example, worked by hand

`$10,000.00` at 12%, interest-only, `THIRTY_360_US`, due on the 31st, started January 10, 2027:

- First bill (January 10 to January 31): `d1 = 10`, `d2 = 30` -> `20` days -> `$10,000 × 0.12 × 20 / 360 = $66.67` (not 21 days / `$70.00`).
- Second bill (January 31 to February 28): `d1 = 30`, `d2 = 30` -> `30` days -> `$100.00`.
- Full year (January 10, 2027 to January 10, 2028): `360` days -> `$1,200.00` (not 361 days / `$1,203.33`).

For a `MODIFY` or `FREQUENCY` signed on May 31, the rest of the split period inherits the clamping bit from `code_before(eff)` whenever `due.day != 31` (including when the new schedule's `dueDay` is 31, e.g., `SEMI_MONTHLY [15, 31]` with `firstDueDate: June 15` or `MONTHLY` with `firstDueDate: June 30`), preventing double-counting May 31.

## Readings we rejected

| Reading | What it would give in the example | Why not |
|---|---|---|
| Apply MSRB G-33 two-date rule to scheduled due dates | Jan 10 -> Jan 31 = 21 days (`$70.00`), next period starts at day 30 -> 361-day year (`$1,203.33`) | Overcharges 1 day every year on month-end loans |
| Key `us30_rest_clamps_31st` off `due_day != 31` in addition to `due.day != 31` | `MODIFY`/`FREQUENCY` on May 31 with `firstDueDate: Jun 15` and `dueDays: [15, 31]` switches clamping mid-day on May 31 | Double-counts May 31 when the first new due date isn't a 31st |
| Drop the 30/360 (SIA) 31st rule for standalone two-date quotes | Changes `calculatePayoffQuote` / `compareCalendars` away from 30/360 (SIA) / FIX code 2 | Two dates without a payment schedule keep 30/360 (SIA) with Feb EOM (note: pure Bond Basis / FIX code 1 has no February rule) |

## What changes for existing loans

Scheduled `THIRTY_360` and `THIRTY_360_US` loans with a due date on the 31st, a `SEMI_MONTHLY` schedule ending on the 31st, a `DUE_DATE` moved to the end of February, or a `MODIFY`/`FREQUENCY` signed on May 31. Three previously pinned 361-day assertions update: `issue_166_suite.rs` (May 15 -> Jul 31 = 75d, `$250.00`), `issue_189_suite.rs` seed `20261227` Bill #4 (`$53.50`), and seed `20261230` Bill #4 (`$64.45`).

## Tests

`tests/reports/end-of-month-is-day-30.test.mjs`, `tests/reports/twice-a-month-due-on-the-31st.test.mjs`, `tests/reports/moved-to-february-28.test.mjs`, `crates/twinpencils-core/tests/integration/issues_209_210_211_suite.rs`, `scripts/ci/laws-on-every-event.test.mjs`, and `ProofCertificateV1`.
