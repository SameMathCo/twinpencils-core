# 2. From the contract to the input

Read the agreement from top to bottom and set one option for each sentence. Set nothing the agreement does not say. When it is silent, use the default and write down that you did.

## Decide in this order

1. **How is interest counted?** By day, or by month. This picks `billingModel` (page 4). It changes more money than all other options together.
2. **How long is a year and a month?** `convention` (page 5).
3. **When are payments due?** First due date, day of the month, frequency (pages 3 and 6).
4. **How are cents rounded?** `roundingMode` and, for daily interest, `interestRoundingRule` (page 5).
5. **Where does a payment go first, and where does extra money go?** Page 7.
6. **What does a late payment cost?** Late fee and grace days (page 10). Extra interest follows from step 1.
7. **What was already planned at signing?** Rate steps, interest-only months, a balloon (page 6).

What happens after signing never changes these answers. It goes into `deposits` (page 7), `fees` (page 10) and `changes` (page 9).

## The agreement says, so set

| The agreement says | Set | Page |
|---|---|---|
| "Interest accrues daily on the unpaid principal balance" | `billingModel: 'DAILY_SIMPLE_INTEREST'` | 4 |
| "Interest is 1/12 of the annual rate on the unpaid principal each month" | `billingModel: 'MONTHLY_ON_BALANCE'` | 4 |
| "The interest is computed in advance and is part of the amount you owe" | `billingModel: 'AMORTIZED'` | 4 |
| "... on the balance as of the last due date, whenever the payment arrives" | `billingModel: 'MONTHLY_ON_BALANCE'` with `regularPaymentsCountFrom: 'DUE_DATE'` | 4 |
| "Divided by 365" / "a 360-day year" / "actual days in the year" | `convention: 'ACTUAL_365'` / `'ACTUAL_360'` / `'ACTUAL_ACTUAL'` | 5 |
| "Twelve months of 30 days" | `convention: 'THIRTY_360'` | 5 |
| "Payments are due on the 15th, starting March 15" | `firstDueDate: '2026-03-15'` (and `dueDay` for the 29th to the 31st) | 3 |
| "Payments are due every two weeks" | `paymentFrequency: 'BI_WEEKLY'`, `termMonths` = the number of payments | 6 |
| "Your monthly payment is $888.49" | `contractPaymentCents: 88_849` | 6 |
| "Interest only for the first 6 months" | `interestOnlyPeriods: 6` | 6 |
| "A final payment of $5,000 of principal" | `balloonPaymentCents: 500_000` | 6 |
| "The rate rises to 14% on January 1, 2027" | `rateOverrides` with `plannedAtOrigination: true` | 6 |
| "The rate will never be below 6% or above 18%" | `rateFloorBps: 600`, `rateCapBps: 1800` | 6 |
| "An origination fee of $300 is taken from the proceeds" | `originationFeeCents: 30_000` | 6 |
| "Payments go to interest first, then principal, then fees" | `allocationStrategy: 'CUSTOM_ORDER'`, `customWaterfall: ['INTEREST', 'PRINCIPAL', 'FEES']` | 7 |
| "Anything above the payment due reduces principal" | `convertExcessToPrincipal: true` | 7 |
| "$15 if a payment is more than 15 days late" | `lateFeeRule` with `graceDays: 15` | 10 |
| "5% of the unpaid amount, at least $5, at most $25" | `lateFeeRule` with `mode: 'PERCENT_OF_UNPAID'`, `minCents`, `maxCents` | 10 |
| "If a remaining balance is under $5, we will not collect it" | `smallBalanceCents: 499` | 11 |
| "You get back part of the origination fee if you pay early" | `originationFeeRebateMethod` | 11 |

## A whole example

> You borrow $10,000.00 on January 15, 2026 at 11.99% a year. Interest accrues daily on the unpaid principal, on the basis of a 365-day year. You make 36 monthly payments of $332.11, on the 15th, starting February 15, 2026. If a payment is more than 10 days late you pay a late fee of $15.00. Payments go to interest first, then to principal, then to fees. Anything above the payment due reduces principal.

```js
import { init, evaluateServicingLoan } from '@samemathco/twinpencils-core';
await init();

const contract = {
  id: 'EX-2',
  name: 'From the contract',
  principalCents: 1_000_000,
  startDate: '2026-01-15',
  annualRatePct: 11.99,
  billingModel: 'DAILY_SIMPLE_INTEREST',
  convention: 'ACTUAL_365',
  termMonths: 36,
  contractPaymentCents: 33_211,
  firstDueDate: '2026-02-15',
  roundingMode: 'ROUND_HALF_UP', // the agreement is silent: written down as our choice
  lateFeeRule: { graceDays: 10, calculation: { mode: 'FLAT_CENTS', flatCents: 1500 }, applyToLoan: true },
  allocationStrategy: 'CUSTOM_ORDER',
  customWaterfall: ['INTEREST', 'PRINCIPAL', 'FEES'],
  convertExcessToPrincipal: true,
};

const signed = evaluateServicingLoan({ ...contract, snapshotDate: contract.startDate });
signed.bills.length; // => 36
signed.bills[0].dueDate; // => '2026-02-15'
signed.summary.regularPaymentCents; // => 33_211
signed.tila.annualPercentageRatePct; // => 11.9778
signed.bills.at(-1).totalDueCents; // => 32_896
```

## Check the contract before any payment

Run the loan on its start date with no deposits, and compare three numbers with the signed paper: the payment, the number and dates of the payments, and the APR. If one is off, an option above is wrong. Fix it before you look at payments: every later difference would only repeat it.

A last payment that is a few cents or dollars away from the others is normal. It takes what the rounding of all other payments left.

Next: [dates](./03-dates.md).
