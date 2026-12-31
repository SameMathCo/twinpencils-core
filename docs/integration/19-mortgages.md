# 19. Mortgages: escrow, insurance, adjustable rates, buydowns

A mortgage is a loan like the others: bills, payments and payoff come from `evaluateServicingLoan`, usually with `billingModel: 'AMORTIZED'` and `convention: 'THIRTY_360'` (page 4). The functions on this page work out the parts around it.

| You want to know | Function |
|---|---|
| How much must be paid into the escrow account each month | `analyzeRespaEscrow` |
| When mortgage insurance ends, and what it costs | `evaluatePmiSchedule` |
| The rate and the payment of an adjustable loan at every reset | `evaluateArmSchedule` |
| What the borrower pays while someone else pays down the rate | `evaluateBuydownSchedule` |
| If the four results add up | `certifyMortgageServicing` |

They do not read each other and do not know your loan. Below is how to carry the result of one into the loan.

```js
import {
  init, analyzeRespaEscrow, evaluatePmiSchedule, evaluateArmSchedule, evaluateBuydownSchedule,
  certifyMortgageServicing, evaluateServicingLoan,
} from '@samemathco/twinpencils-core';
await init();
```

## Escrow

The borrower pays taxes and insurance in advance, one twelfth a month. Once a year the servicer checks if the account will have enough in each of the next 12 months (US rule: 12 CFR 1024.17).

```js
const escrow = (startingBalanceCents) => analyzeRespaEscrow({
  startingBalanceCents,
  disbursements: [{ month: 5, amountCents: 300_000, label: 'Property tax' }, { month: 8, amountCents: 120_000, label: 'Insurance' }, { month: 11, amountCents: 300_000, label: 'Property tax' }],
});
const low = escrow(100_000);
[low.baseMonthlyDepositCents, low.requiredStartingBalanceCents, low.shortageCents]; // => [60_000, 180_000, 80_000]
low.recommendedMonthlyPaymentCents; // => 66_667
const high = escrow(200_000);
[high.surplusCents, high.surplusRefundRequired]; // => [20_000, true]
const pos = analyzeRespaEscrow({ startingBalanceCents: 5_000, disbursements: Array.from({ length: 12 }, (_, i) => ({ month: i + 1, amountCents: 10_000 })) });
[pos.lowestProjectedBalanceCents, pos.deficiencyCents]; // => [5_000, 0]
```

$7,200 a year is $600 a month. In November the account would be $600 below zero, and two months of deposits ($1,200) should always stay in it. So it must start with $1,800. With $1,000 it is $800 short; spread over 12 months that is $66.67 more a month.

<!-- options: RespaEscrowInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `startingBalanceCents` | The money in the account on the day of the check. It may be negative. | Always. | Required |
| `disbursements` | What will be paid out in the next 12 months. | Always. | Required |
| `startMonth` | The calendar month of the first of the 12 months, 1 to 12. | The year of the account does not start in January. | 1 |
| `monthlyDepositCents` | The deposit used for the look ahead. | You want to test another amount. | One twelfth of the disbursements |
| `cushionMonths` | Months of deposits that must always stay in the account: 0, 1 or 2. More is refused, because the federal limit is one sixth of a year. | State law or the agreement allows less than two. | 2 |
| `shortageSpreadMonths` | Over how many months a shortage is paid back, 1 to 60. | You give more time. The federal rule asks for at least 12 months when the shortage is one monthly deposit or more. | 12 |
| `roundingMode` | How cents are rounded (page 5). | Your system rounds in another way. | `'ROUND_HALF_EVEN'` |

<!-- options: EscrowDisbursement -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `month` | The calendar month, 1 to 12. | Always. | Required |
| `amountCents` | The amount. | Always. | Required |
| `label` | A note. | You want to know the lines apart. | None |

<!-- report: RespaEscrowReport -->
| Field | What it is and when to use it |
|---|---|
| `startMonth`, `cushionMonths` | The values used. |
| `annualDisbursementsCents`, `baseMonthlyDepositCents` | The bills of the year, and one twelfth of them. |
| `targetCushionCents` | The cushion in cents. |
| `lowestTrialBalanceCents` | The lowest point of the year for an account that starts with $0. |
| `requiredStartingBalanceCents` | The cushion minus that lowest point: what should be in the account today. |
| `actualStartingBalanceCents`, `varianceCents` | What is in it, and the difference. |
| `shortageCents`, `surplusCents` | The difference as a positive number, in the field it belongs to. |
| `surplusRefundRequired` | `true` from a surplus of $50.00 on. The federal rule then asks for a refund within 30 days. |
| `deficiencyCents` | How negative the account balance is on the day of the check (`Math.max(0, -startingBalanceCents)`, per 12 CFR 1024.17). |
| `lowestProjectedBalanceCents` | The lowest projected balance in the next 12 months if nothing changes (`Math.min(...months.map(m => m.endingBalanceCents))`). |
| `shortageMonthlyRecoveryCents` | The part of the shortage to pay each month. |
| `recommendedMonthlyPaymentCents` | The new monthly escrow payment: deposit plus that part. |
| `months` | The 12 months. |

<!-- report: RespaEscrowMonthRow -->
| Field | What it is and when to use it |
|---|---|
| `step`, `month` | 1 to 12, and the calendar month. |
| `trialBalanceCents` | The balance of an account that starts with $0. |
| `targetBalanceCents` | The balance the account should have at the end of the month. |
| `openingBalanceCents`, `depositCents`, `disbursementCents`, `endingBalanceCents` | The month with the real starting balance and the base deposit, before a shortage is paid back. |

## Mortgage insurance

A conventional loan above 80% of the value of the home needs insurance. In the US the borrower can ask to end it when the plan reaches 80%, and it must end by itself at 78%, or at half of the term if that comes first (12 U.S.C. 4902).

```js
const home = { startDate: '2026-01-01', originalPropertyValueCents: 40_000_000, originalLoanAmountCents: 36_000_000, annualRatePct: 6.5, termMonths: 360, pmiAnnualRateBps: 50 };
const pmi = evaluatePmiSchedule(home);
[pmi.originalLtvBps, pmi.periods[0].monthlyPmiCents]; // => [9_000, 15_000]
[pmi.borrowerRequest80Date, pmi.effectiveAutoTerminationDate, pmi.totalPmiPaidCents]; // => ['2033-12-01', '2035-02-01', 1_635_000]
const fha = evaluatePmiSchedule({ ...home, originalLoanAmountCents: 38_600_000, pmiType: 'FHA_MIP', pmiAnnualRateBps: 55 });
[fha.upfrontMipCents, fha.lifeOfLoanMip, fha.effectiveAutoTerminationDate]; // => [675_500, true, null]
```

<!-- options: PmiScheduleInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `startDate`, `originalLoanAmountCents`, `termMonths` | The loan as signed. Up to 480 months. Extra payments are not part of this plan. | Always. | Required |
| `originalPropertyValueCents` | The value at the start: the lower of price and appraisal. | Always. | Required |
| `annualRatePct`, `annualRateBps` | The rate of the loan. | Give one. | Required (refused if both are missing) |
| `pmiAnnualRateBps` | The yearly premium in basis points, 0 to 1000: 50 is 0.5%. | Always. | Required |
| `pmiType` | Which rules. | FHA loans. | `'BORROWER_PAID_CONVENTIONAL'` |
| `fhaUpfrontMipBps` | The one-time FHA premium in basis points of the loan. Only for `FHA_MIP`. | It is not the usual 1.75%. | 175 |
| `roundingMode` | How cents are rounded (page 5). | Your system rounds in another way. | `'ROUND_HALF_EVEN'` |

<!-- values: PmiType -->
| Value | What it does | Use it when |
|---|---|---|
| `BORROWER_PAID_CONVENTIONAL` | The premium is the same every month, from the original loan amount. None at 80% or less. Ends at 78% or at half of the term. | Conventional loans. |
| `FHA_MIP` | A one-time premium, then a monthly one. It runs for the whole loan above 90% of the value, else for 11 years. The monthly amount uses the average unpaid principal balance of each loan year per HUD Handbook 4000.1 / 24 CFR 203.284. | FHA loans. |

<!-- report: PmiScheduleReport -->
| Field | What it is and when to use it |
|---|---|
| `pmiType`, `originalLtvBps` | The rules used, and loan divided by value: 9000 is 90%. |
| `upfrontMipCents` | The one-time FHA premium. 0 for a conventional loan. |
| `borrowerRequest80Period`, `borrowerRequest80Date` | The payment after which the plan is at 80%: from then on the borrower may ask to end the insurance. |
| `autoTermination78Period`, `autoTermination78Date` | The payment after which the plan is at 78%. |
| `midpointPeriod` | Half of the term. |
| `effectiveAutoTerminationPeriod`, `effectiveAutoTerminationDate` | The last payment with insurance. `null` when there is none, or when it never ends. |
| `lifeOfLoanMip` | `true`: FHA insurance that never ends. |
| `totalPmiPaidCents` | All monthly premiums. The one-time premium is not in it. |
| `periods` | One line per payment. For FHA loans ignore the 80% and 78% fields; only the "effective" ones count. |

<!-- report: PmiPeriodRow -->
| Field | What it is and when to use it |
|---|---|
| `period`, `dueDate` | The payment. |
| `openingBalanceCents`, `closingBalanceCents`, `ltvBps` | The balance before and after it, and what is left in percent of the original value. |
| `pmiActive`, `monthlyPmiCents` | If this payment has a premium, and how much. |

To put the premium on the bills of a loan, use `perTermFees` (page 10), one entry per payment with a premium.

## Adjustable rates

A "5/1 ARM with 2/2/5 caps" has a fixed rate for 5 years. Then once a year the rate becomes index plus margin, at most 2 points up or down at the first reset, 2 at later ones, and never more than 5 points above the first rate.

```js
const terms = {
  startDate: '2026-01-01', principalCents: 30_000_000, termMonths: 360, initialAnnualRatePct: 5,
  fixedPeriods: 60, adjustmentIntervalPeriods: 12, marginBps: 275, initialCapBps: 200, periodicCapBps: 200, lifetimeCapBps: 500,
  indexRatesBps: [{ effectivePeriod: 61, indexBps: 430 }, { effectivePeriod: 73, indexBps: 650 }], roundingMode: 'ROUND_HALF_UP',
};
const arm = evaluateArmSchedule(terms);
const resets = arm.periods.filter((p) => p.isReset);
resets.slice(0, 3).map((p) => [p.period, p.annualRatePct, p.paymentCents]); // => [[61, 7, 194_708], [73, 9, 230_219], [85, 9.25, 234_717]]
```

Index 4.30 plus margin 2.75 would be 7.05%, the first cap stops it at 7%. A year later 9.25% is stopped at 9%.

**From the schedule to the loan.** Give each new rate to the loan as a `RATE` change. Date it on the due date *before* the reset, because that is where the month with the new rate begins. Then all 360 bills are the same:

```js
const loan = {
  id: 'EX-19', name: 'Adjustable', startDate: '2026-01-01', snapshotDate: '2026-01-01', principalCents: 30_000_000, termMonths: 360, annualRatePct: 5,
  billingModel: 'AMORTIZED', convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO',
};
const paid = arm.periods.slice(0, 359).map((p) => ({ id: `P-${p.period}`, effectiveDate: p.dueDate, amountCents: p.paymentCents }));
const rates = (back) => resets.map((p) => ({ id: `R-${p.period}`, type: 'RATE', effectiveDate: arm.periods[p.period - 1 - back].dueDate, annualRatePct: p.annualRatePct }));
const run = (back) => evaluateServicingLoan({ ...loan, snapshotDate: '2055-12-01', deposits: paid, changes: rates(back) });
run(1).bills.every((b, i) => b.totalDueCents === arm.periods[i].paymentCents); // => true
[run(1).summary.payoffQuoteCents, arm.periods[358].closingBalanceCents]; // => [232_922, 232_922]
```

A change dated on the due date of the reset itself starts one month too late, and the payoff is wrong. Enter a rate only when it is known: rates of the future are a guess.

<!-- options: ArmScheduleInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `startDate`, `principalCents`, `termMonths` | The loan. Up to 480 months. | Always. | Required |
| `initialAnnualRatePct`, `initialAnnualRateBps` | The rate at the start. | Give one. | **0%, with no warning** |
| `fixedPeriods` | How many payments have the first rate: 60 for a 5/1. The first reset is one payment later. | Always. | Required |
| `adjustmentIntervalPeriods` | Payments between resets, 1 to 120: 12 for once a year, 6 for a 5/6. | Always. | Required |
| `marginBps` | Added to the index, up to 5000. | Always. | Required |
| `indexRatesBps` | The index, with the payment from which it counts. A reset takes the newest one so far. | From the first reset on. | The first rate stays |
| `initialCapBps` | The largest step at the first reset, up or down. | Always. | Required |
| `periodicCapBps` | The largest step at every later reset. | Always. | Required |
| `lifetimeCapBps` | The rate never goes more than this above the first rate. | Always. | Required |
| `lifetimeFloorBps` | The rate never goes below this. | The agreement has a lowest rate; often it is the margin. | 0 |
| `rateRoundingIncrementPct` | Rounds index plus margin to the nearest step: `0.125` for one eighth. | The agreement rounds the rate. | Not rounded |
| `paymentCapBps` | The payment never rises by more than this at a reset: 750 is 7.5%. What the payment does not cover is added to the balance. | Older loans with a payment cap. | No payment cap |
| `negAmortCapPct` | When the balance would pass this percentage of the original amount (100 to 200), the payment is worked out again without the cap. | Together with `paymentCapBps`. | No such limit |
| `roundingMode` | How cents are rounded (page 5). | Your system rounds in another way. | `'ROUND_HALF_EVEN'` |

<!-- options: ArmIndexObservation -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `effectivePeriod` | The number of the payment from which this index counts. | Always. | Required |
| `indexBps` | The index in basis points. Take the value the agreement names, often the one 45 days before the reset. | Always. | Required |

<!-- report: ArmScheduleReport -->
| Field | What it is and when to use it |
|---|---|
| `initialAnnualRateBps`, `lifetimeCeilingBps`, `lifetimeFloorBps` | The first rate, the highest and the lowest one possible. |
| `minRateBps`, `maxRateBps` | The lowest and highest rate that came up. |
| `totalInterestCents`, `totalPaymentCents` | The sums over the whole term. |
| `peakBalanceCents` | The highest balance. Above the original amount means unpaid interest was added. |
| `negAmortRecastPeriods` | Payments at which `negAmortCapPct` was reached. |
| `periods` | One line per payment. |

<!-- report: ArmPeriodRow -->
| Field | What it is and when to use it |
|---|---|
| `period`, `dueDate` | The payment. |
| `annualRatePct`, `annualRateBps` | The rate of the month. The percentage is exact, basis points are rounded. |
| `isReset` | `true` on the payments with a reset. |
| `recastReason` | Why the payment was worked out again: `SCHEDULED_RATE_RESET`, `PAYMENT_CAP_RESET` (the payment cap held it down) or `NEG_AMORT_CAP_RECAST`. Else `null`. |
| `openingBalanceCents`, `interestCents`, `principalCents`, `paymentCents`, `closingBalanceCents` | The payment and its parts. |

## Buydowns

With a "2-1 buydown" the borrower pays as if the rate were 2 points lower in the first year and 1 point lower in the second. The seller or lender pays the difference from an account that is filled at the start.

```js
const buydown = evaluateBuydownSchedule({ startDate: '2026-01-01', principalCents: 30_000_000, termMonths: 360, noteAnnualRatePct: 6.5, yearlyReductionsBps: [200, 100] });
[1, 13, 25].map((n) => buydown.periods[n - 1].borrowerPaymentCents); // => [152_006, 170_337, 189_620]
buydown.totalSubsidyEscrowCents; // => 682_764
```

The loan itself runs at the full rate. In `evaluateServicingLoan` give two deposits on each due date, the borrower's part and `subsidyDrawCents`. Do not lower the rate with a `RATE` change: interest and principal are those of the note.

<!-- options: BuydownScheduleInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `startDate`, `principalCents`, `termMonths` | The loan. | Always. | Required |
| `noteAnnualRatePct`, `noteAnnualRateBps` | The rate in the note. | Give one. | **0%, with no warning** |
| `yearlyReductionsBps` | How much lower the rate is in year 1, 2 and so on, up to 10 years: `[200, 100]` for a 2-1, `[300, 200, 100]` for a 3-2-1. | Always. | Required |
| `roundingMode` | How cents are rounded (page 5). | Your system rounds in another way. | `'ROUND_HALF_EVEN'` |

<!-- report: BuydownScheduleReport -->
| Field | What it is and when to use it |
|---|---|
| `noteAnnualRateBps`, `noteMonthlyPaymentCents` | The rate and the payment of the note. |
| `totalSubsidyEscrowCents` | What must be in the account at the start. |
| `totalBorrowerPaymentsCents`, `totalNotePaymentsCents` | What the borrower pays in all, and what the note asks for. |
| `endingSubsidyBalanceCents` | What is left of the account. 0 when all is right. |
| `periods` | One line per payment. |

<!-- report: BuydownPeriodRow -->
| Field | What it is and when to use it |
|---|---|
| `period`, `dueDate` | The payment. |
| `noteRateBps`, `effectiveRateBps` | The rate of the note, and the one the borrower's payment is worked out with. |
| `notePaymentCents`, `borrowerPaymentCents`, `subsidyDrawCents` | The full payment, the borrower's part and the part from the account. |
| `subsidyBalanceAfterCents` | What is then left in the account. |

## Do the numbers add up?

```js
const proof = certifyMortgageServicing({ pmi: home, arm: terms });
[proof.status, proof.invariants.map((c) => c.id)]; // => ['CERTIFIED', ['INV_HPA_PMI_THRESHOLDS', 'INV_ARM_CAP_BOUNDS']]
```

It runs the calculations again and checks that balances roll forward, limits hold and accounts end at 0. It does not say that your input matches the agreement or the law.

<!-- options: MortgageCertificationInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `escrow`, `pmi`, `arm`, `buydown` | The inputs you gave to `analyzeRespaEscrow`, `evaluatePmiSchedule`, `evaluateArmSchedule` and `evaluateBuydownSchedule`. | Give the ones you use, at least one. | Not checked |

<!-- report: MortgageCertificationReport -->
| Field | What it is and when to use it |
|---|---|
| `status` | `'CERTIFIED'`, or `'INVARIANT_FAILED'`. |
| `allInvariantsProved` | `true` when all checks passed. |
| `invariants` | One line per check. |

<!-- report: MortgageInvariantCheck -->
| Field | What it is and when to use it |
|---|---|
| `id` | The check: `INV_RESPA_ESCROW_CONSERVATION`, `INV_HPA_PMI_THRESHOLDS`, `INV_ARM_CAP_BOUNDS` or `INV_BUYDOWN_SUBSIDY_CONSERVATION`. |
| `passed`, `detail` | The result, and the parts of the check. |

Next: [Cards and credit lines](./20-cards-and-credit-lines.md)
