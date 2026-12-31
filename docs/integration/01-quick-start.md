# 1. Quick start

One loan in, one report out. This page gets the first loan running and shows the habits that save trouble later.

## Load the library

| Where it runs | What to do |
|---|---|
| Node 20.16 or later | Nothing. It loads itself. `await init()` does no harm. |
| Browser, web worker, older Node 20 | `await init()` once, before the first call. |
| A place that loads the WebAssembly file itself (edge workers) | `initSync(module)` with the module or its bytes. |

`isCoreReady()` says if it is loaded. `coreVersion()` gives the version: store it next to every number you keep.

## The first loan

```js
import { init, coreVersion, evaluateServicingLoan, certifyServicingLoan } from '@samemathco/twinpencils-core';

await init();

const loan = {
  id: 'EX-1',
  name: 'Example loan',
  startDate: '2026-01-01', // interest starts
  snapshotDate: '2026-04-15', // the day you look at the loan
  principalCents: 1_000_000, // $10,000.00
  annualRatePct: 12,
  termMonths: 12,
  contractPaymentCents: 88_849, // the payment in the agreement
  billingModel: 'DAILY_SIMPLE_INTEREST', // page 4
  allocationStrategy: 'FIFO', // page 7
  convention: 'ACTUAL_365', // page 5
  roundingMode: 'ROUND_HALF_UP', // page 5
  deposits: [
    { id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 },
    { id: 'P2', effectiveDate: '2026-03-10', amountCents: 88_849 }, // nine days late
    { id: 'P3', effectiveDate: '2026-04-01', amountCents: 88_849 },
  ],
};

const report = evaluateServicingLoan(loan);
```

## The numbers most people need

```js
report.summary.regularPaymentCents; // => 88_849
report.summary.remainingPrincipalCents; // => 760_955
report.summary.payoffQuoteCents; // => 764_457
report.summary.totalPastDueCents; // => 0
report.highlights.daysPastDue; // => 0
report.summary.nextUpcomingDueDate; // => '2026-05-01'
report.warnings; // => []
certifyServicingLoan(loan).status; // => 'CERTIFIED'
```

Page 13 lists every field of the report.

## Six rules for every call

1. **Money is whole cents.** `$888.49` is `88_849`. Only the simple `Loan` of `verifyLoan` takes dollars (page 14).
2. **A rate goes in one of two fields.** `annualRatePct: 11.375` for 11.375%, or `annualRateBps: 1200` for 12.00%. With both, `annualRatePct` counts. Leaving out both is refused.
3. **Dates are `YYYY-MM-DD`,** with no time of day.
4. **A name that does not exist is refused,** so a typing error never passes unseen.
5. **Read `report.warnings` every time.** An entry means that some of your input was not used, or was used in a special way (page 22).
6. **Leave out what the agreement does not say.** Every option has a default, and the pages name it.

```js
evaluateServicingLoan({ ...loan, anualRatePct: 12 }); // throws unknown field `anualRatePct`
evaluateServicingLoan({ ...loan, principalCents: 10_000.5 }); // throws expected i64
evaluateServicingLoan({ ...loan, annualRatePct: undefined }); // throws the interest rate is missing
```

## How errors arrive

| Call | What happens with input it cannot use |
|---|---|
| Most functions | They throw an `Error`. The message names the field. |
| `calculateFixedMonthly` | Returns `{ ok: false, error: { code, field } }` (page 16). |
| `validateTransactionLog`, `replayFeeLedger` | Return a `status` other than `CALCULATED`, with a `code` and the number of the event (pages 16 and 18). |
| `evaluateServicingPortfolio`, `verifyPortfolio`, `monthEndPortfolioTotals` | One bad loan does not stop the others. It is listed with its error (page 15). |

## What to keep

Keep the input you sent, `coreVersion()` and the report. With the same input and the same version the answer is the same to the cent, on every machine. That is the whole proof of a number.

Next: [from the contract to the input](./02-contract-to-input.md).
