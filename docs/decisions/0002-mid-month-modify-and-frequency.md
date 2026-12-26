# 0002: Mid-month `MODIFY` and `FREQUENCY` settle accrued interest first

- **Status:** accepted
- **Issues:** #170
- **Models:** all three (`DAILY_SIMPLE_INTEREST`, `MONTHLY_ON_BALANCE`, `AMORTIZED`)

## The rule

When a `MODIFY` or `FREQUENCY` change takes effect on a date `eff` inside a billing period, accrued interest from the period anchor through `eff` is booked first, and then `unpaidInterest` (`KEEP` / `ADD_TO_PRINCIPAL` / `FORGIVE`) is applied before building the new schedule. The first modified/switched bill covers only `[eff, firstDueDate]` (or `[first_period_start, firstDueDate]` counted by days for `MONTHLY_ON_BALANCE` when not a whole period), so pre-change days are neither lost nor double-counted.

## Where it comes from

Our decision (SameMathCo), enforcing conservation of accrued interest (Law 5 in [`docs/QA.md`](../QA.md#1-the-laws-every-loan-has-to-keep)) and option distinctness (Law 10: every choice of `MODIFY.unpaidInterest` changes the numbers in every model). We found no single public source governing unsecured consumer-loan mid-month modifications directly; the closest state refinancing rules are Illinois ([38 IAC 110.80(d)](https://www.law.cornell.edu/regulations/illinois/Ill-Admin-Code-tit-38-SS-110.80)) and Florida ([Fla. Stat. § 516.031(5)](https://m.flsenate.gov/Statutes/516.031), at most 60 days of unpaid interest).

## Example, worked by hand

$10,000.00 at 12%, 12 months from 2026-01-01, 30/360, $888.49 on the 1st. February and March are paid on time ($8,415.14 left on March 1). On March 10 (9 days accrued = `8,415.14 × 0.12 × 9 / 360 = $25.25`), a `MODIFY` starts with `firstDueDate: 2026-04-01`:

- `KEEP`: $25.25 stays unpaid interest; March 10–April 1 stub is 21 days on $8,415.14 = $58.91 (total $84.15, zero jump on March 10).
- `ADD_TO_PRINCIPAL`: $25.25 capitalizes onto principal ($8,440.39), unpaid interest becomes $0.00, and future interest accrues on $8,440.39.
- `FORGIVE`: $25.25 is forgiven; unpaid interest becomes $0.00 and payoff drops by $25.25.

**Longer first period (> 1 month):** If a `MODIFY` takes effect on `2026-06-10` with `firstDueDate: 2026-08-01` (e.g., `#120.4`), the 9 days `2026-06-01 -> 2026-06-10` are booked first, and the first new bill covers the full 51 days `2026-06-10 -> 2026-08-01` counted by days under 30/360 (`MONTHLY_ON_BALANCE` matches `DAILY_SIMPLE_INTEREST` and `AMORTIZED` instead of charging a single whole month).

For a mid-month `FREQUENCY` change on March 10 in `DAILY_SIMPLE_INTEREST`: `Mar 1 -> Mar 10` ($25.25) is already booked into unpaid interest, so the first new bill accrues from `Mar 10` (not `Mar 1`), preventing a 9-day double charge.

## Readings we rejected

| Reading | What it would give | Why not |
|---|---|---|
| Ignore `unpaidInterest` on `MONTHLY_ON_BALANCE` and `AMORTIZED` | All three options (`KEEP`, `ADD_TO_PRINCIPAL`, `FORGIVE`) return identical numbers; payoff drops on March 10 without a payment | Violates Laws 5 and 10 |
| Overwrite `mob_last_assessed_date = d` on `FREQUENCY` without booking `first_period_start -> d` | Drops 9 days of accrued interest | Violates Law 5 |
| Start `DAILY_SIMPLE_INTEREST` `sim_freq` from `first_period_start` after `advance_dsi_to(fe.eff)` | Double-counts 9 days of interest | Violates Law 5 |

## What changes for existing loans

Loans with mid-month `MODIFY` (`MONTHLY_ON_BALANCE`, `AMORTIZED`) or mid-month `FREQUENCY` (`DAILY_SIMPLE_INTEREST`, `MONTHLY_ON_BALANCE`).

## Tests

Laws 2, 5, and 10, `tests/reports/new-agreement-keeps-the-interest.test.mjs`, and `crates/twinpencils-core/tests/integration/issue_170_171_172_174_175_179_suite.rs`.
