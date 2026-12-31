# Integration guide

This guide explains how to set up a loan so that the numbers are right: what every option does, when to use it, why, and what happens if you leave it out. Every number in it comes from the library and is checked again on every build.

The rules behind the numbers are in the [calculation spec](../CALCULATION_SPEC.md), the published standards in [STANDARDS](../STANDARDS.md), and the reasons for our choices in the [decision records](../decisions). You need none of them to start.

## Start here

| You want to | Read |
|---|---|
| Use the library for the first time | [1](./01-quick-start.md), [2](./02-contract-to-input.md), [3](./03-dates.md), [4](./04-billing-models.md), then [7](./07-payments.md) |
| Take over loans from another system | [2](./02-contract-to-input.md), [4](./04-billing-models.md), [5](./05-day-counts-and-rounding.md), [12](./12-hand-over.md), then [14](./14-verify.md) |
| Check the numbers of another system | [2](./02-contract-to-input.md), [14](./14-verify.md), [23](./23-my-numbers-differ.md) |
| Build statements, letters or a payoff page | [13](./13-report.md), [10](./10-fees.md), [11](./11-payoff.md) |
| Close the books of a month | [15](./15-portfolios.md), [3](./03-dates.md) |
| Look up one word | [All options from A to Z](./options-a-z.md) |

If you are an AI assistant that writes an integration: read this page, then pages 2 and 3. Look up every option in the A to Z list before you use it. Don't guess what a name means.

## All pages

| | Page | The question it answers |
|---|---|---|
| 1 | [Quick start](./01-quick-start.md) | How do I get the first loan running? |
| 2 | [From the contract to the input](./02-contract-to-input.md) | Which sentence of the agreement is which option? |
| 3 | [Dates](./03-dates.md) | Which date goes into which field? |
| 4 | [Billing models](./04-billing-models.md) | How is interest counted, and what does a late payment cost? |
| 5 | [Day counts and rounding](./05-day-counts-and-rounding.md) | How long is a month, and what happens to half a cent? |
| 6 | [Rates, payments and terms](./06-rates-payments-terms.md) | How do I enter what was planned at signing? |
| 7 | [Payments](./07-payments.md) | Where does the money of a payment go? |
| 8 | [Returns and refunds](./08-returns-and-refunds.md) | What if money goes back? |
| 9 | [Changes after signing](./09-changes.md) | How do I enter what was agreed later? |
| 10 | [Fees](./10-fees.md) | How do I charge fees, and check late fees? |
| 11 | [Payoff](./11-payoff.md) | What closes the loan today, and on the next days? |
| 12 | [Hand-over](./12-hand-over.md) | How do I start in the middle of a loan? |
| 13 | [The report](./13-report.md) | Which field answers my question? |
| 14 | [Checking another system](./14-verify.md) | Does another ledger follow the contract, and why not? |
| 15 | [Many loans, month end and owners](./15-portfolios.md) | How do I run a whole book? |
| 16 | [APR and single calculations](./16-apr-and-single-calculations.md) | How do I get one number without a whole loan? |
| 17 | [Rounding, timing and replay](./17-rounding-and-timing.md) | Why are they a few cents apart? |
| 18 | [The fee ledger](./18-fee-ledger.md) | Were the fees allowed, and was a refund complete? |
| 19 | [Mortgages](./19-mortgages.md) | Escrow, insurance, adjustable rates, buydowns |
| 20 | [Cards and credit lines](./20-cards-and-credit-lines.md) | A statement, a grace period, a home equity line |
| 21 | [Commercial](./21-commercial.md) | A credit facility, a cash advance, a lease |
| 22 | [Warnings and errors](./22-warnings-and-errors.md) | What does this message want from me? |
| 23 | [My numbers differ](./23-my-numbers-differ.md) | Where do I look first? |

## The structure of a loan

A loan has three parts. They come from different places and change at different times, so keep them apart in your system. You put them together only for the call.

| Part | What is in it | Where it comes from | When it changes |
|---|---|---|---|
| **Contract** | Amount, rate, dates, billing model, rounding, fee rules | The signed agreement (pages 2 to 7, 10, 11) | Never |
| **History** | `deposits`, `fees`, `changes`, `interestAdjustments` | Your ledger (pages 7 to 10) | You add an entry for each event |
| **View** | `snapshotDate`, `asKnownOnDate`, `include` | The question you ask (pages 3 and 13) | With every call |

```js
import { init, evaluateServicingLoan } from '@samemathco/twinpencils-core';
await init();

const contract = {
  id: 'EX-0',
  name: 'Structure',
  startDate: '2026-01-01',
  principalCents: 1_000_000,
  annualRatePct: 12,
  termMonths: 12,
  contractPaymentCents: 88_849,
  billingModel: 'DAILY_SIMPLE_INTEREST',
  convention: 'ACTUAL_365',
  roundingMode: 'ROUND_HALF_UP',
  allocationStrategy: 'FIFO',
  convertExcessToPrincipal: true,
};
const history = {
  deposits: [
    { id: 'P-1', effectiveDate: '2026-02-01', amountCents: 88_849 },
    { id: 'P-2', effectiveDate: '2026-03-01', amountCents: 88_849 },
  ],
  changes: [
    { id: 'C-1', type: 'DUE_DATE', effectiveDate: '2026-03-20', dueDate: '2026-04-01', newDueDate: '2026-04-15' },
  ],
};
const view = { snapshotDate: '2026-04-10', include: ['HIGHLIGHTS', 'SUMMARY', 'WARNINGS'] };

const report = evaluateServicingLoan({ ...contract, ...history, ...view });
[report.summary.payoffQuoteCents, report.highlights.daysPastDue, report.summary.nextUpcomingDueDate]; // => [852_034, 0, '2026-04-15']
```

Five rules keep this structure sound:

1. **Never edit the contract.** What was agreed later is an entry in `changes`, with the day it was agreed.
2. **Never delete an event.** A payment that bounced gets a `returnedDate`, a wrong one `active: false` (page 8). Then every old report can still be repeated.
3. **Give every event the `id` it has in your system.** The report names it in every line it touched.
4. **Check the contract before the first payment** (page 2), and every new kind of loan with `certifyServicingLoan` (page 14).
5. **Store the input, `coreVersion()` and the report together.**

## One event, one place

Some things can be entered in more than one way. This is the way to choose:

| What happened | Use | Not |
|---|---|---|
| The rate, a payment amount or a due date changes, and this is **in the contract** | `rateOverrides`, `paymentOverrides`, `dueDateOverrides` (pages 6 and 3) | `changes` |
| The same, **agreed later** | `RATE`, `PAYMENT`, `DUE_DATE` in `changes` (page 9) | The lists above |
| A month without payment, agreed later | `SKIP` (page 9) | `skippedPeriods`, a payment of 0 |
| More months, agreed later | `TERM` (page 9) | `termExtensionMonths`, another `termMonths` |
| Several of these in one new agreement | One `MODIFY` (page 9) | Four single changes |
| Part of the debt is given up | `FORGIVE` (page 9) | `balanceModifications`, a payment |
| All extra money goes to principal | `convertExcessToPrincipal` (page 7) | A split you make yourself |
| One payment is meant for principal | `applyTo: ['PRINCIPAL']` on it (page 7) | `balanceModifications` |
| A payment bounced | `returnedDate` (page 8) | `refunds`, deleting it |
| You sent money back | `refunds` (page 8) | A negative payment |
| A fee with every bill | `perTermFees` (page 10) | `fees` |
| A fee on a day | `fees` (page 10) | A higher payment |
| Fees with their rules, limits and refunds | `replayFeeLedger` (page 18) | |

## Which function

For a loan that is being paid, `evaluateServicingLoan` is the one you need. The others answer special questions.

**Set up**

<!-- functions -->
| Function | What it answers | Page |
|---|---|---|
| `init` | Loads the library. Call it once, before anything else. | [1](./01-quick-start.md) |
| `initSync` | Loads the library at once from a module or bytes that you already have. | [1](./01-quick-start.md) |
| `isCoreReady` | Is it loaded? | [1](./01-quick-start.md) |
| `coreVersion` | Which version calculates? Store it with every number. | [1](./01-quick-start.md) |

**One loan**

<!-- functions -->
| Function | What it answers | Page |
|---|---|---|
| `evaluateServicingLoan` | Everything about one loan on one day: bills, payments, balance, payoff, days late, APR. | [1](./01-quick-start.md) to [13](./13-report.md) |
| `generatePayoffSchedule` | What closes the loan on each of the next days? | [11](./11-payoff.md) |
| `calculatePayoffQuote` | A payoff from a balance and two dates, without a loan. | [11](./11-payoff.md) |
| `findModificationTerms` | Which terms bring the payment down to an amount the borrower can pay? | [9](./09-changes.md) |

**Many loans**

<!-- functions -->
| Function | What it answers | Page |
|---|---|---|
| `evaluateServicingPortfolio` | Everything about each loan of a list. A bad loan does not stop the others. | [15](./15-portfolios.md) |
| `monthEndTotals` | What was charged, paid and corrected in one month, for one loan? | [15](./15-portfolios.md) |
| `monthEndPortfolioTotals` | What was charged, paid and corrected in one month, for a list of loans? | [15](./15-portfolios.md) |
| `splitBetweenOwners` | Which owner gets how much of a payment? | [15](./15-portfolios.md) |

**Checking**

<!-- functions -->
| Function | What it answers | Page |
|---|---|---|
| `verifyLoan`, `verifyPortfolio` | Does another ledger split each payment as the contract says? | [14](./14-verify.md) |
| `explainLoanDifferences`, `explainPortfolioDifferences` | Why do two ledgers differ? | [14](./14-verify.md) |
| `compareInterestMethods` | What would this loan cost under another method? | [14](./14-verify.md) |
| `certifyServicingLoan` | Does the report agree with itself? | [14](./14-verify.md) |
| `inferRoundingPolicy` | How does the other system round? | [17](./17-rounding-and-timing.md) |
| `inferPaymentTiming` | On which day does the other system credit payments? | [17](./17-rounding-and-timing.md) |

**One number**

<!-- functions -->
| Function | What it answers | Page |
|---|---|---|
| `calculateLoanSchedule` | The payment and the schedule of a simple monthly loan. | [16](./16-apr-and-single-calculations.md) |
| `calculateFixedMonthly` | The payment and the schedule of a simple monthly loan, in a strict format between two systems. | [16](./16-apr-and-single-calculations.md) |
| `calculateDatedApr` | The APR of any dated advances and payments. | [16](./16-apr-and-single-calculations.md) |
| `calculatePeriodInterest` | The interest between two dates. | [16](./16-apr-and-single-calculations.md) |
| `calculatePrecomputedRebate` | The interest to give back when a precomputed loan ends early. | [16](./16-apr-and-single-calculations.md) |
| `compareCalendars`, `checkCalendarAdditivity` | What does each day count make of two dates, and may a period be split? | [16](./16-apr-and-single-calculations.md) |
| `validateTransactionLog` | Does the event log of a test loan keep the rules of its product? | [16](./16-apr-and-single-calculations.md) |
| `compareRoundingModes`, `simulateRoundingLifecycle` | What does each rounding do to one number, or to a whole loan? | [17](./17-rounding-and-timing.md) |
| `evaluatePaymentTiming` | What does the time of a payment change? | [17](./17-rounding-and-timing.md) |
| `replayDsiLoan`, `evaluateDsiThreeView` | Daily interest payment by payment, without bills. | [17](./17-rounding-and-timing.md) |

**Fees, mortgages, cards, commercial**

<!-- functions -->
| Function | What it answers | Page |
|---|---|---|
| `replayFeeLedger`, `compareFeeLedger` | Was every fee allowed, and does a statement agree? | [18](./18-fee-ledger.md) |
| `mergeFeeRules` | The list of usual fees together with your own. | [18](./18-fee-ledger.md) |
| `analyzeRespaEscrow` | Is there enough in the escrow account for the next year? | [19](./19-mortgages.md) |
| `evaluatePmiSchedule` | What does mortgage insurance cost, and when does it end? | [19](./19-mortgages.md) |
| `evaluateArmSchedule` | The rate and the payment after each reset. | [19](./19-mortgages.md) |
| `evaluateBuydownSchedule` | Who pays how much while a buydown lasts? | [19](./19-mortgages.md) |
| `certifyMortgageServicing` | Do these mortgage results agree with themselves? | [19](./19-mortgages.md) |
| `evaluateRevolvingCycle` | One statement of a credit card or a credit line. | [20](./20-cards-and-credit-lines.md) |
| `evaluateHelocSchedule` | A home equity line from the draw period to the end. | [20](./20-cards-and-credit-lines.md) |
| `certifyRevolvingAccount` | Does the statement agree with itself? | [20](./20-cards-and-credit-lines.md) |
| `evaluateCreditFacility` | Interest and unused fees of a business credit line. | [21](./21-commercial.md) |
| `evaluateMcaFactorLoan` | What does a cash advance with a factor rate cost as an APR? | [21](./21-commercial.md) |
| `evaluateLeaseSchedule` | The debt and the asset of a lease, month by month. | [21](./21-commercial.md) |

`BUILT_IN_FEE_CATALOG` is the list of usual fees (page 18). The names of the formats are exported too: `FIXED_MONTHLY_VERSION`, `TRANSACTION_LOG_VERSION`, `VALIDATION_RESULT_VERSION`, `FEE_LEDGER_VERSION`, `PROOF_CERTIFICATE_VERSION`.

The examples are in JavaScript. The JSON is the same everywhere: in the Rust crate, in the WebAssembly module and in the bindings for Python, Go, Java, .NET, Ruby, PHP and Perl (folder `bindings`). Every option on these pages has the same name and the same effect there. Only the names of the functions follow each language, for example `evaluate_servicing_loan` in Python.

## Words

| Word | What it means here |
|---|---|
| Bill, period | What is due on one due date. Period 1 is the first bill. |
| Basis point (bps) | A hundredth of a percent. 1200 bps is 12%. |
| Snapshot | The loan as it was at the end of one day, the `snapshotDate`. |
| Payoff | What closes the loan on that day: principal, interest up to that day, and unpaid fees. |
| Past due | What was due before that day and is not paid. |
| Early payment window | How many days before a due date a payment counts as this bill (monthly interest only). |
| Waterfall | The order in which a payment pays fees, interest and principal. |
| Set aside | Principal that waits without interest until the end. Also called deferred principal or forbearance. |
| Finance charge | A cost of the credit that counts in the APR. |
| Hand-over | Going on with a loan from its state on one day, in the library or from another system. |

## How this guide stays right

Three checks run on every build.

- `scripts/ci/test-doc-examples.mjs` runs every example. The value after `// =>` is what the library has to return.
- `scripts/ci/test-doc-coverage.mjs` reads `index.d.ts` and the tables of these pages. Every option, value, change, argument, report field, warning and function has exactly one row, no cell is empty, and no row names something that does not exist. The comment above a table (`<!-- options: ServicingDeposit -->`) says what it is about.
- `scripts/ci/write-declaration-comments.mjs` puts the text of the rows above the options in `index.d.ts`, so your editor shows it. It never touches a comment that a person wrote.

When you add an option, a value or a report field:

1. Add its row on the page where it belongs: what it does, when to use it, and what happens without it. If another option can do the same, say which one to choose. Write every cell so that it can be read alone, because an editor shows it above the option.
2. Add an example in which it changes a number.
3. Run `node scripts/ci/test-doc-coverage.mjs --write` for the list from A to Z, and `node scripts/ci/write-declaration-comments.mjs --write` for the comments in `index.d.ts`.

The same goes for a question that comes up more than once, and for a mistake that somebody made because a page was not clear. Both are bugs of this guide.
