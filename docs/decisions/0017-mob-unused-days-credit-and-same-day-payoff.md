# 0017: `MONTHLY_ON_BALANCE` unused-days credit balance basis and `creditUnusedDaysOnPayoff: 'SAME_DAY'`

- **Status:** accepted
- **Issues:** #56, #74, #325, #326
- **Models:** `MONTHLY_ON_BALANCE` only (refused fail-closed on `DAILY_SIMPLE_INTEREST` and `AMORTIZED` per `#333` / Law 10)

## The rule

When an early regular payment inside `earlyPaymentWindowDays` assesses a full period's interest ahead on a `MONTHLY_ON_BALANCE` loan, the engine records the charged period in `ChargedAhead { paid_on, from, due, principal, interest, changes_seen }` (and hands it across `closingSnapshot -> opening` via `prepaidFuturePeriods` with optional `chargedOn`).

On a payoff quote or closing payment on day `d` strictly before `due`, the unused-days credit for that charged period is:

`unused = max(charged.interest - cost_through(charged.from, d, charged.principal), 0)`

evaluated strictly on the **balance the period was actually charged on** (`charged.principal`), never on post-payment remaining principal.

`creditUnusedDaysOnPayoff` accepts three values in JSON (Rust `UnusedDaysCredit`):
- `false` (`UnusedDaysCredit::None`, **default**): no unused-days credit; preserves existing behavior.
- `'SAME_DAY'` (`UnusedDaysCredit::SameDay`): credits back unused days only for periods charged ahead by payments made **on the payoff day itself** (`charged.paid_on == d`). Earlier months paid ahead are not credited.
- `true` (`UnusedDaysCredit::All`): credits back unused days for any period charged ahead before `d`.

When `'SAME_DAY'` is set, `monthEndTotals` does **not** subtract `unusedInterestCreditCents` from an open loan's month-end interest balance.

## Where it comes from

SameMathCo design decision implementing Rule `E-2` ("A loan paid in full owes no interest after the day the money is received", `38 CFR 36.4311`) and `E-3` ("The payoff quoted for a day closes the loan that day, in one payment or in several"), consistent with ADR `0009` payment-splitting invariance.

## Example, worked by hand

`$10,000.00` at `12.00%`, 12 months from `2026-01-01`, `THIRTY_360`, `ROUND_HALF_UP`, `MONTHLY_ON_BALANCE`, `$888.49` regular payment:

1. **Charged-balance rule (`#325`, `creditUnusedDaysOnPayoff: true`):**
   - Feb 1 bill paid on Feb 1 (`$888.49`, principal `$9,211.51`); Mar 1 bill paid early on Feb 20 (`$888.49`, charged `$92.12` for February on `$9,211.51`).
   - Payoff on Feb 25: 24 days on `$9,211.51` cost `$73.69`, so unused-day credit is `$92.12 - $73.69 = $18.43` (not the earlier `#74` post-payment balance formula `$16.83`), payoff quote is `$8,396.71`, and paying `$8,396.71` closes at `$0.00` with `$173.69` total interest.
2. **Same-day payoff (`#326`, `creditUnusedDaysOnPayoff: 'SAME_DAY'`, `partialMonths: { extraPrincipal: 'BY_DAYS' }`):**
   - Payoff quote on Jan 20 is `$10,063.33` (`$10,000.00` + 19 days = `$63.33`).
   - First payment of `$5,031.66` arrives on Jan 20 (inside the early window -> charged `$100.00` for January on `$10,000.00`, leaving `$5,068.34`).
   - Same-day unused-days credit is `$100.00 - $63.33 = $36.67`, so the quote for the rest of Jan 20 is `$5,068.34 - $36.67 = $5,031.67`.
   - Paying `$5,031.67` on Jan 20 closes the loan at `$0.00`. If it does not arrive on Jan 20, the quote goes back up to `$5,068.34` on Jan 21.

## Readings we rejected

| Reading | What it would give | Why not |
|---|---|---|
| Compute unused-day credit on post-payment remaining principal (old `#74`) | `$1.00` short of payoff left `$28.56`; two halves left `$27.55` | Credit depended on the payoff payment itself, breaking quote closure |
| Default `creditUnusedDaysOnPayoff` to `'SAME_DAY'` immediately | Changes existing open-loan quotes on Jan 20 after partial payment | Avoids surprising silent behavior changes on existing callers; opt-in first |
| Tell callers to use `true` for same-day split payoffs | Credits prior months paid ahead on earlier days | Changes agreements that do not rebate previously paid months |
| Merge all same-day deposits into one virtual payment | Under `'WHOLE'`, quote falls overnight | Breaks ADR `0010` and affects loans that are never paid off |

## What changes for existing loans

- With `creditUnusedDaysOnPayoff: false` (default): nothing changes.
- With `creditUnusedDaysOnPayoff: true`: corrected from post-payment balance to charged balance (`#325`; e.g., `#74` moves from credit `$16.83` / payoff `$8,398.31` to `$18.43` / `$8,396.71`).
- With `creditUnusedDaysOnPayoff: 'SAME_DAY'`: new opt-in value.

## Tests

`tests/reports/credit-for-unused-days.test.mjs`, `tests/reports/payoff-in-parts-on-one-day.test.mjs`, `crates/twinpencils-core/tests/integration/issues_65_to_78_suite.rs` (`issue_74_*`), `conformance/standards/published-examples.test.mjs` (`E-3`), and `scripts/ci/laws-on-every-event.test.mjs`.
