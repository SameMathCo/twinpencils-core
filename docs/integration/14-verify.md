# 14. Checking the numbers of another system

## Which function

| You want to know | Function |
|---|---|
| Does another ledger split each payment as the contract says? | `verifyLoan`, for many loans `verifyPortfolio` |
| Why do they differ? | `explainLoanDifferences`, for many loans `explainPortfolioDifferences` |
| What would the same loan cost under another method? | `compareInterestMethods` |
| Does a report of this library agree with itself? | `certifyServicingLoan` |

**A difference says that two calculations are not the same. It does not say which one is wrong.** Read the contract first, set the options by it (page 2), and then compare. When many loans show the same cause, look at your input before you blame the other system.

```js
import {
  init, evaluateServicingLoan, verifyLoan, verifyPortfolio, explainLoanDifferences,
  explainPortfolioDifferences, compareInterestMethods, certifyServicingLoan,
} from '@samemathco/twinpencils-core';
await init();
```

## Two kinds of input

**The full case** takes a `ServicingLoanInput`, the same input as `evaluateServicingLoan`. It knows every change, frequency, fee and hand-over. Use it whenever you already have this input.

```js
const servicingLoan = {
  id: 'EX-14',
  name: 'Check a ledger',
  startDate: '2026-01-01',
  snapshotDate: '2026-04-10',
  principalCents: 1_000_000,
  annualRatePct: 12,
  termMonths: 12,
  contractPaymentCents: 88_849,
  billingModel: 'DAILY_SIMPLE_INTEREST',
  allocationStrategy: 'FIFO',
  convention: 'ACTUAL_365',
  roundingMode: 'ROUND_HALF_UP',
  deposits: [
    { id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 },
    { id: 'P2', effectiveDate: '2026-03-04', amountCents: 88_849 },
    { id: 'P3', effectiveDate: '2026-04-01', amountCents: 88_849 },
  ],
};
const posted = [
  { depositId: 'P1', interestCents: 10_333, principalCents: 78_516, balanceCents: 921_484 },
  { depositId: 'P2', interestCents: 9522, principalCents: 79_327, balanceCents: 842_157 },
  { depositId: 'P3', interestCents: 7860, principalCents: 80_989, balanceCents: 761_168 },
];
const result = verifyLoan({ servicingLoan, posted }, '2026-04-10');

result.firstDifference.id; // => 'P1'
result.firstDifference.changes.map((c) => [c.field, c.expected, c.reported, c.delta]); // => [['interest', 101.92, 103.33, 1.41], ['principal', 786.57, 785.16, -1.41], ['balance', 9213.43, 9214.84, 1.41]]
result.endingBalanceDelta; // => 3.83
```

**The simple case** takes a short loan in dollars and one record per payment. Use it for a quick check of a plain monthly loan when you have no full input. It knows no changes, no other frequency and no hand-over.

```js
const loan = {
  id: 'EX-14-S',
  loanAmount: 10_000,
  annualInterestRate: 0.12,
  term: 12,
  startDate: '2026-01-01',
  billingModel: 'DAILY_SIMPLE_INTEREST',
  roundingMode: 'ROUND_HALF_UP',
  payments: [
    { id: 'P1', date: '2026-02-01', amount: 888.49 },
    { id: 'P2', date: '2026-03-04', amount: 888.49 },
  ],
};
const reported = {
  P1: { interest: 101.92, fees: 0, principal: 786.57, balance: 9213.43 },
  P2: { interest: 93.9, fees: 0, principal: 794.59, balance: 8418.84 },
};
verifyLoan({ loan, reported }, '2026-04-10').firstDifference; // => undefined
```

The names differ between the two, and mixing them up is refused or gives another loan:

| | Simple case | Full case |
|---|---|---|
| Money | Dollars (`888.49`) | Cents (`88_849`) |
| Rate | `annualInterestRate: 0.12` (a fraction) or `annualRatePct: 12` | `annualRatePct: 12` or `annualRateBps: 1200` |
| Term | `term` | `termMonths` |
| Payments | `payments[]` with `date` and `amount` | `deposits[]` with `effectiveDate` and `amountCents` |
| Principal only | `principalOnly: true` | `applyTo: ['PRINCIPAL']` (page 7) |
| Rate changes | `rateChanges[]` | `RATE` in `changes[]` (page 9) |

<!-- arguments: verifyLoan, verifyPortfolio, explainLoanDifferences, explainPortfolioDifferences -->
| Argument | What it does | Use it when |
|---|---|---|
| `loanCase` | One case, simple or full. | `verifyLoan`, `explainLoanDifferences`. |
| `cases` | A list of cases. Both kinds may stand in one list. | `verifyPortfolio`, `explainPortfolioDifferences`. |
| `asOf` | The day the ledger was read. In the full case it replaces `snapshotDate`. A payment after it is refused in the simple case and not compared in the full case. | Always. Take the day of the other system's export. |

<!-- options: ServicingVerifyCase, ServicingPostedPayment -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `servicingLoan` | The loan as you give it to `evaluateServicingLoan`. | Always in the full case. | Required |
| `posted` | One record for each payment that counts on `asOf`. | Always in the full case. | Required. A missing record is refused. |
| `toleranceCents` | Differences up to this many cents are not listed. | The other system rounds in another way and you look for larger differences. | 0 |
| `seed` | A note about an error you planted yourself. It comes back unchanged. | You build a demonstration or a test. | Nothing |
| `depositId` | Which payment the record is about: the `id` in `deposits[]`. | Always. | Required |
| `feesCents`, `interestCents`, `principalCents` | How the other system split the payment, in cents. | Always. | 0, so a difference will show |
| `balanceCents` | The principal after the payment in the other system. | You know it. | Taken as right, not compared |
| `fees`, `interest`, `principal`, `balance` | How the other system split the payment, and the principal after it, in dollars. | Your export has dollars. Give one of the two, or both with the same value. | The fields in cents count |

<!-- options: Loan, LoanPayment, LoanCase, SeedEvidence -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `loan`, `reported` | The short loan, and the split the other system posted: one `Posting` per payment id. | Always in the simple case. | Required |
| `seed`, `paymentId`, `field`, `reason` | A note about an error you planted: which payment, which field (`'interest'` or `'fees'`), how much (`amount`), and why. | Demonstrations and tests. | Nothing |
| `id`, `startDate`, `loanAmount`, `term` | Name, first day, amount in dollars, number of monthly payments (at most 360). | Always. | Required |
| `annualInterestRate`, `annualRatePct` | The rate as a fraction (0.12), or in percent (12). | Give one. | 0% |
| `payments`, `date`, `amount` | The payments: `id`, day, dollars. | Always. | Required |
| `principalOnly` | This payment pays principal only. | The customer asked for it. | `false` |
| `billingModel` | How interest is counted (page 4). | Give it always. The default is not the most common kind of loan. | `'AMORTIZED'` |
| `convention`, `roundingMode` | Day count and rounding (page 5). | Give them always. | `'ACTUAL_365'` for daily interest, `'THIRTY_360'` for the other two; `'ROUND_HALF_EVEN'` |
| `contractPaymentCents` | The signed payment, in cents. | The contract states it. | Calculated |
| `toleranceCents` | Differences up to this many cents are not listed. | The other system rounds in another way and you look for larger differences. | 0 |
| `dueDay`, `firstDueDate`, `dueDates`, `dueDateOverrides` | The due dates (page 3). | The due day is not the start day, or you use `'WITHIN_BILLING_PERIOD'`. | Every month on the start day |
| `interestRoundingRule` | When interest is rounded to a cent (page 5). Daily interest only. | The ledger rounds once per billing period. | `'PER_PAYMENT'` |
| `rateChanges` | A list of `effectiveDate` with `annualRatePct` or `annualRateBps`. | The rate changed. | None |
| `fees` | Dated fees (page 10). | Fees were charged. Without them a posted fee cannot be explained. | None |
| `earlyPaymentWindowDays`, `regularPaymentsCountFrom` | How early a payment may come and still pay its bill, and whether it counts from its due date. Monthly method only (page 4). | The agreement or the other system does not use the defaults. | 15, `'RECEIVED'` |

<!-- values: PostingField -->
| Value | What it does | Use it when |
|---|---|---|
| `'interest'` | The interest part of a payment. | You ask why interest differs. |
| `'fees'` | The fee part. | You ask why fees differ. |
| `'principal'` | The principal part. | You ask why principal differs. |
| `'balance'` | The principal after the payment. | You ask what is left. |

## The result of `verifyLoan`

<!-- report: VerifiedLoan, VerifiedPaymentRow, FieldComparison -->
| Field | What it is and when to use it |
|---|---|
| `coreVersion` | The version of the library. Store it with the result. |
| `loan` | The loan as it was read. Check here that your input was understood. |
| `rows` | One line per payment. |
| `id`, `date`, `amount` | Which payment, its day, and its amount in dollars. |
| `comparisons` | All four fields of this payment, equal or not. |
| `changes` | Only the fields that differ by more than the tolerance. |
| `field`, `expected`, `reported`, `delta` | Which number, what the contract gives, what the other system has, and reported minus expected. In dollars. |
| `firstDifference` | The first line with a difference. **Start here: later differences often follow from it.** Missing when all agree. |
| `endingBalance`, `endingBalanceDelta` | The balance after the last payment, and how far apart the two are. |
| `seed` | Your own note. |

## Many loans

```js
const wrongTerm = { ...loan, id: 'EX-14-BAD', term: 0 };
const book = verifyPortfolio([{ servicingLoan, posted }, { loan, reported }, { loan: wrongTerm, reported }], '2026-04-10');
[book.checked, book.matched, book.flagged, book.errors.length]; // => [3, 1, 1, 1]
book.totals.history; // => [{ month: '2026-02', gap: 1.41 }, { month: '2026-03', gap: 2.73 }, { month: '2026-04', gap: 3.83 }]
```

One bad record does not stop the others. It goes to `errors`, so `checked` is `matched` plus `flagged` plus the errors. **Look at `errors` first:** a loan that could not be read was not checked.

<!-- report: PortfolioReport, PortfolioLoanError, DashboardTotals -->
| Field | What it is and when to use it |
|---|---|
| `coreVersion`, `asOf` | The version and the day of the check. |
| `checked`, `matched`, `flagged` | How many cases came in, how many agree, how many differ. |
| `results` | One `VerifiedLoan` for each case that could be read. |
| `errors`, `loanId`, `error` | The cases that could not be read, and why. |
| `largestDifference`, `affected` | The largest ending balance difference, and all of them added up without their signs. |
| `totals` | Sums over all loans, in dollars: |
| `expected`, `reported` | The ending balances. |
| `receipts`, `received` | How many payments, and how much money. |
| `principal`, `interest`, `fees` | How the payments should have been split. |
| `history` | For each `month`, the sum of the balance differences at that time (`gap`). It shows when a problem began. |

## Why do they differ?

`explainLoanDifferences` takes the same cases. For each payment that differs it tries typical mistakes one after another. It lists a cause only when that mistake gives **exactly** the posted split. After each payment it goes on from the balance of the other system, so each difference stands alone and does not repeat the one before.

```js
const why = explainLoanDifferences({ servicingLoan, posted }, '2026-04-10');
why.primaryCause; // => 'DAY_COUNT'
why.differences.map((d) => [d.paymentId, d.field, d.deltaCents, d.causes[0].detail]); // => [['P1', 'interest', 141, 'Day count Actual360 instead of Actual365'], ['P2', 'interest', 132, 'Day count Actual360 instead of Actual365'], ['P3', 'interest', 110, 'Day count Actual360 instead of Actual365']]
[why.differences[0].causes[0].laterPaymentsExplained, why.differences[0].causes[0].laterPayments]; // => [2, 2]
```

The posted ledger divides by 360 where the contract divides by 365. That one mistake explains all three payments.

**How to read it:** trust a cause that also explains the later payments. A single payment can fit several causes by chance, above all when it is one cent off.

<!-- report: LoanDifferenceExplanation, ExplainedDifference, DifferenceCause -->
| Field | What it is and when to use it |
|---|---|
| `coreVersion`, `loanId`, `asOf` | Version, loan, day. |
| `differences` | One line for each payment that differs. |
| `paymentId`, `date`, `field` | Which payment, and the first field that differs: fees, then interest, then principal, then balance. |
| `expectedCents`, `reportedCents`, `deltaCents` | What the contract gives for this payment from the other system's balance, what was posted, and reported minus expected. |
| `supportedSide` | `'EXPECTED_CONTRACT'`: the input is complete enough to judge. `'INPUT_INCOMPLETE'`: something is missing in your input, for example the fees. Complete it before you decide. |
| `causes` | The mistakes that give this posting, best one first. Empty when none fits. |
| `code`, `detail` | The cause and a sentence about it. |
| `laterPaymentsExplained`, `laterPayments` | How many of the later payments the same mistake explains, out of how many. |
| `endingBalanceDeltaCents` | How far apart the balances are at the end. |
| `primaryCause` | The first cause of the first difference. Missing when there is none. |

<!-- causes -->
| Cause | What it means | What to do |
|---|---|---|
| `DAY_COUNT` | The posted interest fits another day count, or one month counted as one twelfth. | Read the contract's words on the day count (page 5). |
| `RATE_CHANGE_MISSED` | A rate change was not applied. The old rate went on. | Check that the change was entered in the other system. |
| `RATE_CHANGE_DATE` | The rate change was applied on another day. | Compare the day on which the new rate starts. |
| `BOTH_ENDPOINTS_INCLUSIVE` | The first and the last day were both counted, so each period has one day too many. | An error in the other system in nearly every case. |
| `PAYMENT_DATE` | The payment was credited 1 to 31 days earlier or later. | Compare the dates: day received, day posted, day cleared (page 7). |
| `WRONG_RATE` | Another rate gives the posted interest. | Compare the rate with the contract. One payment alone proves nothing. |
| `ROUNDING_MODE` | Another rounding gives the posted cents. | Set `roundingMode`, or use `toleranceCents` (page 5). |
| `FEE_SKIPPED` | A fee was owed and the payment did not pay it. | Compare the payment order (page 7). |
| `SPLIT_REVERSED` | Interest and principal are swapped. | An error in the export or in the other system. |
| `DUPLICATE_PAYMENT` | The payment was posted twice. | Look for a second record of it. |
| `INTEREST_CAPITALIZED` | Unpaid interest was added to the principal and earned interest. | Check that the contract allows it. |
| `PRINCIPAL_ONLY_IGNORED` | The payment was marked as principal only, but fees and interest were paid first. | Check the instruction that came with the payment. |
| `INPUT_LIMITATION` | A fee was posted, but your input has no dated fees. | Add the fees to your input and run it again. |

In the full case the library tries only `DAY_COUNT` and `ROUNDING_MODE`. Use the simple case when you need the other causes and the loan is a plain monthly one.

```js
const lateFee = [{ id: 'F1', effectiveDate: '2026-03-02', amountCents: 1500 }];
const feePosted = { P1: reported.P1, P2: { interest: 93.9, fees: 15, principal: 779.59, balance: 8433.84 } };
const short = (e) => e.differences.map((d) => [d.paymentId, d.field, d.supportedSide, d.causes.map((c) => c.code)]);
short(explainLoanDifferences({ loan, reported: feePosted }, '2026-04-10')); // => [['P2', 'fees', 'INPUT_INCOMPLETE', ['INPUT_LIMITATION']]]
short(explainLoanDifferences({ loan: { ...loan, fees: lateFee }, reported: feePosted }, '2026-04-10')); // => []
```

The first call says that your input is incomplete. With the fee in it, nothing is left to explain.

```js
const all = explainPortfolioDifferences([{ servicingLoan, posted }, { loan, reported: feePosted }], '2026-04-10');
all.causeGroups.map((g) => [g.code, g.loanCount, g.totalImpactCents]); // => [['INPUT_LIMITATION', 1, 1500], ['DAY_COUNT', 1, 383]]
```

<!-- report: PortfolioExplanationReport, PortfolioCauseGroup -->
| Field | What it is and when to use it |
|---|---|
| `coreVersion`, `asOf`, `checked`, `loansWithDifferences` | Version, day, how many cases, and how many of them differ. |
| `loans` | One `LoanDifferenceExplanation` per case that could be read. |
| `causeGroups` | The loans grouped by `primaryCause`, the largest group first. **Work through these, not through single loans.** |
| `code` | The cause of the group. `'UNEXPLAINED'` when no cause fits. |
| `loanCount`, `loanIds` | How many loans, and which. |
| `totalImpactCents` | The ending balance differences of these loans, added up without signs. |
| `errors` | The cases that could not be read. |

## The same loan under two methods

`compareInterestMethods` runs one loan twice. Use it before you change a method, to size the effect of a wrong setting, or to explain to somebody why two systems differ.

```js
const { deposits, ...terms } = servicingLoan;
const compared = compareInterestMethods({
  loan: terms,
  deposits,
  a: { label: 'By the contract', convention: 'ACTUAL_365' },
  b: { label: 'Year of 360 days', convention: 'ACTUAL_360' },
  closeOn: '2026-04-10',
});
[compared.aTotalInterestCents, compared.bTotalInterestCents, compared.totalInterestDiffCents]; // => [29_583, 29_999, -416]
[compared.payoff.aPayoffCents, compared.payoff.bPayoffCents, compared.payoff.payoffDiffCents]; // => [763_036, 763_452, -416]
```

<!-- options: CompareInterestMethodsInput, CompareInterestMethodRule -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `loan` | A `ServicingLoanInput`. Here some fields may be missing: `id`, `name`, `snapshotDate`, `billingModel`, `convention`, `roundingMode` and `allocationStrategy`. | Always. | Required. The missing fields come from `a`, then `DAILY_SIMPLE_INTEREST`, `THIRTY_360`, `ROUND_HALF_UP`, `FIFO`. |
| `deposits` | The payments. They replace `loan.deposits`. | You keep the payments apart from the loan. | `loan.deposits` |
| `a`, `b` | What is different on each side. | Always. | Required |
| `closeOn` | Both sides are paid off on this day, each with its own payoff. | You want the whole cost up to a payoff. | No payoff. `snapshotDate` counts. |
| `label` | A name for the side. | You show the result to people. | The billing model and the day count |
| `billingModel`, `convention`, `roundingMode`, `interestRoundingRule` | These replace the settings of the loan on this side (pages 4 and 5). | You compare them. | As in `loan` |
| `earlyPaymentWindowDays`, `partialMonths`, `creditUnusedDaysOnPayoff`, `earlyInstallments` | These replace the settings of the loan on this side (pages 4 and 7). `creditUnusedDaysOnPayoff` accepts `false`, `'SAME_DAY'`, or `true`. | You compare them. | As in `loan` |
| `regularPaymentsCountFrom` | Sets `'RECEIVED'` or `'DUE_DATE'` on this side for `MONTHLY_ON_BALANCE`. | You compare the two note rules side by side. | As in `loan` |

<!-- report: CompareInterestMethodsReport, ComparedPaymentRow, ComparedPayoffSummary -->
| Field | What it is and when to use it |
|---|---|
| `coreVersion`, `loanId`, `aLabel`, `bLabel`, `snapshotDate` | Version, loan, the two names, the day. |
| `payments` | One line per payment. All differences are a minus b. |
| `depositId`, `effectiveDate`, `isClosingPayoff` | Which payment, when, and whether it is the payoff of `closeOn`. |
| `aInterestCents`, `bInterestCents`, `interestDiffCents` | The interest part on each side. |
| `aPrincipalCents`, `bPrincipalCents`, `principalDiffCents` | The principal part on each side. |
| `aBalanceAfterCents`, `bBalanceAfterCents`, `balanceDiffCents` | The principal after the payment. |
| `cause` | A short text about the likely reason. A hint for people, not a code. |
| `aTotalInterestCents`, `bTotalInterestCents`, `totalInterestDiffCents` | All interest paid. **The answer to "what does the other method cost?"** |
| `aEndingPrincipalCents`, `bEndingPrincipalCents`, `endingPrincipalDiffCents` | The principal at the end. 0 with `closeOn`. |
| `payoff`, `closeOn` | Only with `closeOn`: the day of the payoff. |
| `aPayoffCents`, `bPayoffCents`, `payoffDiffCents` | The payoff on each side. |
| `aPayoffInterestCents`, `bPayoffInterestCents`, `payoffInterestDiffCents` | The interest inside the payoff. |

## The certificate

`certifyServicingLoan` takes the same input as `evaluateServicingLoan`. It calculates the loan and then checks the result against itself in seven ways. You can also pass `certify: true` directly to `evaluateServicingLoan` (or `evaluateServicingPortfolio`) to get both the report and `report.certificate` in a single call — even when `include` filters the returned sections.

```js
const certificate = certifyServicingLoan(servicingLoan);
[certificate.status, certificate.skippedChecks, certificate.invariants.length]; // => ['CERTIFIED', [], 7]

const withCert = evaluateServicingLoan({ ...servicingLoan, certify: true });
[withCert.certificate.status, withCert.certificate.invariants.length]; // => ['CERTIFIED', 7]

const slimCert = evaluateServicingLoan({ ...servicingLoan, include: ['SUMMARY'], certify: true });
[Boolean(slimCert.summary), slimCert.bills, slimCert.certificate.status]; // => [true, undefined, 'CERTIFIED']
```

<!-- options: ServicingLoanInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `certify` | Runs the seven runtime invariant checks over the full unfiltered report and attaches `report.certificate` in the same call. | You want both numbers and their `ProofCertificateV1` in one call. | `false` (`certificate` is omitted) |

**What it proves:** the parts of the report fit together. No cent is lost between payments, bills and balances. **What it does not prove:** that your input is right, that the settings fit the contract, or that the law is met. A loan with a wrong rate is certified as well.

Use it in tests and in a nightly run over every loan. When the status is `'INVARIANT_FAILED'`, do not use the numbers. Look for the line in `invariants` with `passed: false` and report it with the input.

<!-- report: ProofCertificateV1, FormalInvariantCheck -->
| Field | What it is and when to use it |
|---|---|
| `version`, `coreVersion` | The version of the certificate's format (`'proof-certificate.v1'`), and of the library. |
| `loanId`, `snapshotDate` | Which loan on which day. |
| `status`, `allInvariantsProved` | `'CERTIFIED'` and `true`: every check passed. `'INVARIANT_FAILED'` and `false`: at least one did not. |
| `consistencyScope` | Always `'SELF_CONSISTENT_RUNTIME_INVARIANTS'`: the report agrees with itself, and no more is claimed. |
| `warningCount` | How many `warnings` the report has. A certified loan can have warnings. **Read them.** |
| `skippedChecks` | Checks that cannot be done for this loan, for example a second calculation of the payoff after a `FORGIVE`. Not an error. |
| `closureChecked` | `true`: the library paid all open bills on their due dates and the loan ended at 0. |
| `invariants` | The seven checks. |
| `id`, `law`, `passed` | The name of the check, its rule as a formula, and the result. |
| `detail`, `verifier` | The numbers of this loan in a sentence, and which program checked it. |
| `engines` | The active runtime invariant verifier that checks the report on every certification call. |

<!-- report: ProofEngineCapability -->
| Field | What it is and when to use it |
|---|---|
| `engine`, `tier`, `target`, `notes` | Name, tier, platform target, and scope of the verifier. |
| `status` | `'ACTIVE'` for the pure-Rust runtime invariant verifier executed inside this call. |

Next: [15. Many loans, month end and owners](./15-portfolios.md).
