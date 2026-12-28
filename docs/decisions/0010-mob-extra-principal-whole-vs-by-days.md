# 0010: `MONTHLY_ON_BALANCE` extra principal timing (`WHOLE` vs `BY_DAYS`)

- **Status:** accepted
- **Issues:** #44, #56, #77, #143, #211, #212
- **Models:** `MONTHLY_ON_BALANCE` (`partialMonths` and per-deposit `extraPrincipalRule`)

## The rule

On a `MONTHLY_ON_BALANCE` loan, `partialMonths` defaults to `'WHOLE'`, under which an extra principal payment made between two due dates lowers the interest base for the entire billing period (borrower-favorable). Setting `partialMonths: 'BY_DAYS'`, `partialMonths: { extraPrincipal: 'BY_DAYS' }`, or per-deposit `extraPrincipalRule: 'BY_DAYS'` prorates the interest across the payment date instead: on whole periods, each sub-stretch charges its share of `1 / periodsPerYear` by day count (see [ADR 0007](./0007-mob-split-whole-period-share.md)).

## Where it comes from

Our decision (SameMathCo) for the `'WHOLE'` default. We found no public rule matching `'WHOLE'` for plain unsecured consumer loans; it is intentionally borrower-favorable. The two closest published federal mortgage rules differ from each other:

- **FHA ([24 CFR 203.558(a)](https://www.ecfr.gov/current/title-24/section-203.558)):** extra principal lowers interest from the day received (matches our `'BY_DAYS'` option).
- **VA ([38 CFR 36.4311](https://www.ecfr.gov/current/title-38/section-36.4311)):** extra principal may wait until the next due date (at most 30 days).

## Example, worked by hand

`$10,000.00` at `12.00%`, `MONTHLY_ON_BALANCE`, `THIRTY_360`, due on the 1st. A `$1,000.00` extra principal payment (`applyTo: ['PRINCIPAL']`) arrives on January 16 (leaving `$9,000.00` balance, splitting the 30-day period into 15 + 15 days):

- **`'WHOLE'` (default, ADR 0010):** entire month charged on `$9,000.00`: `9,000 × 0.12 / 12 = $90.00`.
- **`'BY_DAYS'` (FHA rule, `24 CFR 203.558(a)`):** 15 days on `$10,000.00` (`$50.00`) + 15 days on `$9,000.00` (`$45.00`) = `$95.00`.
- **Next due date (VA rule, `38 CFR 36.4311`, not default):** entire month charged on `$10,000.00` = `$100.00`.

## Readings we rejected

| Reading | What it would give in the example | Why not |
|---|---|---|
| Claim `'WHOLE'` comes from a statute or FHA/VA rule | Misattributes a library design choice as external law | Neither FHA (`$95.00`) nor VA (`$100.00`) gives `$90.00` |
| Force `'BY_DAYS'` silently as the default | Raises February 1 interest from `$90.00` to `$95.00` for existing callers | Existing `MONTHLY_ON_BALANCE` contracts rely on `'WHOLE'` as default; callers needing FHA behavior opt into `'BY_DAYS'` |
| Mix raw `actualDays/365` with `1/12` on split whole periods | `$1.00` extra could save more than `$1.03` or less than `$1.00` | Solved by whole-period day share ([ADR 0007](./0007-mob-split-whole-period-share.md)) |

## Near-payoff last-cent boundary on `'WHOLE'` (`#241` Comment 4)

Under `'WHOLE'`, the near-payoff check triggers once a payment covers fees, interest due ahead of principal, and **all** remaining principal (`cash_to_clear_principal`). One cent below that threshold is treated as an ordinary extra-principal payment, which lowers the entire month's interest base under `'WHOLE'`.

Worked example: `$10,000.00` at `12.00%`, `MONTHLY_ON_BALANCE`, `THIRTY_360`, due on the 1st, `$100.00` interest paid on `2027-02-01` (`$10,000.00` principal remaining, `$0.00` overdue interest), paying on **February 11, 2027** (`10` days into February), inspected on **March 1, 2027**:

- **`'WHOLE'`, payment of `$10,000.00` (reaches `cash_to_clear_principal`):** triggers near-payoff; settles the `10`-day stub (`$33.33` interest, `$133.33` cumulative interest paid), leaving `$33.33` principal and **`$33.66`** payoff on March 1.
- **`'WHOLE'`, payment of `$9,999.99` (`$0.01` short of clearing principal):** treated as an ordinary extra-principal payment leaving `$0.01` of principal; under `'WHOLE'`, the entire month's interest is recomputed on `$0.01` (`$0.00` interest, `$100.00` cumulative interest paid), leaving **`$0.01`** payoff on March 1.
- **`'BY_DAYS'`:** preserves the 10-day accrued interest (`$33.33`) on both sides of the boundary — `$10,000.00` leaves **`$33.55`** (`$33.33` principal + `$0.22` interest for 20 days), and `$9,999.99` leaves **`$33.34`** (`$0.01` principal + `$33.33` unpaid interest).

**Decision (Option 1):** Keep the `'WHOLE'` rule as specified for compatibility with existing contracts. Callers requiring day-prorated mid-month interest near payoff should select **`partialMonths: 'BY_DAYS'`** (or per-deposit `extraPrincipalRule: 'BY_DAYS'`, see [ADR 0007](./0007-mob-split-whole-period-share.md)).

## What changes for existing loans

None — documents existing options and clarifies that `'WHOLE'` is our decision rather than an external regulation, including the near-payoff last-cent boundary (`#241` Comment 4).

## Tests

`conformance/standards/published-examples.test.mjs` (`I-5`), `crates/twinpencils-core/tests/integration/issues_209_210_211_suite.rs` (`issue_211_3_mob_split_whole_period_day_share`), `crates/twinpencils-core/tests/integration/issues_243_to_246_suite.rs`, and `docs/STANDARDS.md` (`I-5`).
