# 0009: Early-payment window and held early installments

- **Status:** accepted
- **Issues:** #44, #56, #60, #74, #75, #87, #142, #149, #187, #211, #212
- **Models:** `MONTHLY_ON_BALANCE` (`earlyPaymentWindowDays`, `creditUnusedDaysOnPayoff`), all three models (`earlyInstallments: 'ON_RECEIPT' | 'ON_DUE_DATE'`)

## The rule

On a `MONTHLY_ON_BALANCE` loan, a regular payment arriving within `earlyPaymentWindowDays` before the next unpaid due date assesses that upcoming bill's full period interest **once everything overdue is paid** (provided the payment can reach the `INTEREST` bucket after fees). When `earlyPaymentWindowDays` spans multiple upcoming bills and excess is not directed to principal (`!convertExcessToPrincipal` / `excessTo != 'PRINCIPAL'`), a single larger payment settles each bill inside the window sequentially, stepping principal down between bills, so one lump payment equals separate payments on the same day. A full pre-due cash refund unwinds early-assessed bills LIFO.

Default `earlyPaymentWindowDays` by payment frequency:
- `MONTHLY`: `15` days
- `SEMI_MONTHLY` / `BI_WEEKLY`: `7` days
- `WEEKLY`: `3` days

Callers may override `earlyPaymentWindowDays` loan-wide or per deposit (including `0` to disable early-bill assessment). Separately, `earlyInstallments: 'ON_DUE_DATE'` holds payments received before `nextDueDate` — up to the amount of the next open bill (`net_cash <= remainingDueCents`) — until their due date (across all three models) instead of applying them immediately on receipt (`'ON_RECEIPT'`, default). Payments strictly larger than the next open bill apply immediately.

## Where it comes from

Our decision (SameMathCo). We found no public rule setting an early-payment window for plain unsecured consumer loans. The closest published rule is for federal student loans: everything above the amount due is a prepayment, and if that is at least one monthly payment it advances the next due date unless the borrower asks otherwise ([34 CFR 685.211(a)(2) and (3)](https://www.ecfr.gov/current/title-34/section-685.211)).

## Example, worked by hand

`$10,000.00` at `12.00%`, weekly `MONTHLY_ON_BALANCE`, `THIRTY_360`, payment `$396.71`, `earlyPaymentWindowDays: 14`.

On `2026-01-02`, two bills fall within 14 days:
- Bill 1 interest on `$10,000.00` for 1/52 year = `10,000 × 0.12 / 52 = $23.08`; principal = `$396.71 - $23.08 = $373.63`; remaining principal = `$9,626.37`.
- Bill 2 interest on `$9,626.37` for 1/52 year = `9,626.37 × 0.12 / 52 = $22.21`; total interest across both bills = `$23.08 + $22.21 = $45.29`.

Paying `$793.42` in one deposit on `2026-01-02` produces the same `$45.29` interest as paying two `$396.71` deposits on `2026-01-02`.

## Readings we rejected

| Reading | What it would give | Why not |
|---|---|---|
| Allow a single payment to assess only one upcoming bill inside the window | `$793.42` lump sum charges `$23.08` interest vs `$45.29` for two `$396.71` payments | Breaks payment-splitting invariance (#211) |
| Assess upcoming bill interest before clearing overdue bills | Paying overdue + next bill on the same day charges less than paying on time | Violates monotonicity (#149) |
| Apply a 15-day window to weekly/biweekly/semi-monthly loans | A 15-day window spans 2–3 weekly bills unintentionally | Frequency-scaled defaults (`15`/`7`/`3`) match one half-period (#87) |

## What changes for existing loans

None — documents existing behavior (`earlyPaymentWindowDays` default `15`/`7`/`3`, multi-bill loop `#211`, `earlyInstallments` default `'ON_RECEIPT'`).

## Tests

`crates/twinpencils-core/tests/integration/issues_209_210_211_suite.rs` (`issue_211_2_mob_multi_bill_early_payment_window`), `scripts/ci/test-overflow-boundaries.mjs`, and `scripts/ci/laws-on-every-event.test.mjs` (Laws 4 and 9).
