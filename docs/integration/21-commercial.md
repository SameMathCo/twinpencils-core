# 21. Business loans, advances and leases

| You have | Function |
|---|---|
| A credit facility or construction loan: money is drawn in parts, with a fee on the part not drawn | `evaluateCreditFacility` |
| A merchant cash advance: a fixed sum for the money, paid back in many small payments | `evaluateMcaFactorLoan` |
| A lease, for the books of the company that rents | `evaluateLeaseSchedule` |

An ordinary business loan with fixed bills needs none of these: use `evaluateServicingLoan` (page 1).

Amounts here are called `...MinorUnits`: the smallest unit of the currency, cents for dollars. The calculation is the same for every currency.

```js
import { init, evaluateCreditFacility, evaluateMcaFactorLoan, evaluateLeaseSchedule } from '@samemathco/twinpencils-core';
await init();
```

## A credit facility

A bank promises $1,000,000. The company draws $400,000 at the start and $200,000 in month 3, and pays $100,000 back in month 5. It pays 10% on what is drawn and 0.5% on what is not.

```js
const facility = evaluateCreditFacility({
  startDate: '2026-01-01', commitmentMinorUnits: 100_000_000, termMonths: 6, annualRatePct: 10, undrawnFeeBps: 50,
  draws: [{ period: 1, amountMinorUnits: 40_000_000 }, { period: 3, amountMinorUnits: 20_000_000 }],
  repayments: [{ period: 5, amountMinorUnits: 10_000_000 }],
});
[facility.totalInterestMinorUnits, facility.totalUndrawnFeesMinorUnits, facility.endingDrawnMinorUnits]; // => [2_569_863, 119_451, 50_000_000]
facility.periods.slice(3, 6).map((p) => [p.period, p.drawnBalanceMinorUnits, p.interestMinorUnits]); // => [[4, 60_000_000, 493_151], [5, 50_000_000, 509_589], [6, 50_000_000, 410_959]]
```

Draws count from the start of their month, repayments at its end: month 5 still bears interest on $600,000. What is open at the end ($500,000) is not paid by the plan; it is due then.

A repayment above the balance is cut, and nothing says so. Compare `totalRepaidMinorUnits` with the sum you sent.

<!-- options: CreditFacilityInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `startDate`, `termMonths` | The first day, and the length: 1 to 480 months. | Always. | Required |
| `commitmentMinorUnits` | The most that can be drawn. A draw above it is refused. | Always. | Required |
| `annualRatePct`, `annualRateBps` | The rate on the drawn money. | Give one. | Required (refused if both are missing) |
| `undrawnFeeBps` | The yearly fee on the money not drawn, up to 1000: 50 is 0.5%. | The agreement has a commitment fee. | 0 |
| `draws`, `repayments` | Money taken and paid back, by month. Several in one month are added. | There are any. | None |
| `interestReserveMinorUnits` | Money set aside at the start that pays the interest until it is used up. It is a pot of its own: using it does not raise the balance. | Construction loans. | 0 |
| `convention` | How days are counted. 30/360 values take 30 days for every month; the others take the real days, `ACTUAL_360` divided by 360 and the rest by 365. | Always: take it from the agreement. Many business loans use `'ACTUAL_360'`. | `'ACTUAL_ACTUAL'`, which here means real days divided by 365, also in a leap year |
| `tranches` | Splits repayments among several lenders. | Senior and junior money. | No split |
| `currencyMinorUnits` | Decimals of the currency: 0 (yen), 2 (dollar) or 3 (dinar). It only comes back in the result. | You show amounts of several currencies. | 2 |
| `roundingMode` | How amounts are rounded (page 5). | Your system rounds in another way. | `'ROUND_HALF_EVEN'` |

<!-- options: FacilityEvent -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `period` | The number of the month, from 1. | Always. | Required |
| `amountMinorUnits` | The amount. | Always. | Required |

<!-- options: FacilityTranche -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `id` | Your name for the part. | Always. | Required |
| `priority` | Who is paid back first: 1 before 2. | Always. | Required |
| `principalMinorUnits` | The full size of this part. The sum is not compared with the money drawn. | Always. | Required |
| `annualRatePct`, `annualRateBps` | Accepted, but not used: all interest is worked out with the one rate of the facility. For parts with different rates call the function once per part. | Not today. | Nothing changes |

<!-- report: CreditFacilityReport -->
| Field | What it is and when to use it |
|---|---|
| `currencyMinorUnits`, `commitmentMinorUnits` | From your input. |
| `totalDrawnMinorUnits`, `totalRepaidMinorUnits`, `endingDrawnMinorUnits` | Drawn, paid back, and still owed at the end. |
| `totalInterestMinorUnits`, `totalUndrawnFeesMinorUnits` | The cost. |
| `totalReserveUsedMinorUnits`, `endingReserveMinorUnits` | What the reserve has paid, and what is left of it. |
| `periods` | One line per month. |

<!-- report: CreditFacilityPeriodRow -->
| Field | What it is and when to use it |
|---|---|
| `period`, `dueDate` | The month and the day its interest is due. |
| `openingDrawnMinorUnits`, `drawMinorUnits`, `repaymentMinorUnits` | The balance before, and what happened. |
| `drawnBalanceMinorUnits`, `undrawnBalanceMinorUnits` | After the repayment: what is owed, and what can still be drawn. |
| `interestMinorUnits`, `undrawnFeeMinorUnits` | The cost of the month. |
| `interestFromReserveMinorUnits`, `cashInterestDueMinorUnits`, `reserveRemainingMinorUnits` | Interest paid from the reserve, interest the borrower must pay, and the reserve after it. The undrawn fee is always paid in cash and is not in it. |
| `trancheAllocations` | How a repayment was split. |

<!-- report: TrancheAllocation -->
| Field | What it is and when to use it |
|---|---|
| `id`, `priority` | The part. |
| `principalPaidMinorUnits`, `endingBalanceMinorUnits` | What it got back this month, and what is left of its full size. |

## A merchant cash advance

A shop gets $50,000 and pays back 1.3 times that in 26 weekly payments. There is no rate in the contract, only the factor. The function works out what it is as a yearly rate.

```js
const advance = { startDate: '2026-01-01', advanceAmountMinorUnits: 5_000_000, factorRateMillionths: 1_300_000, paymentCount: 26, paymentFrequencyDays: 7 };
const plain = evaluateMcaFactorLoan(advance);
[plain.paybackAmountMinorUnits, plain.regularPaymentMinorUnits, plain.imputedAprPct]; // => [6_500_000, 250_000, 106.5861]
const withFee = evaluateMcaFactorLoan({ ...advance, originationFeeMinorUnits: 150_000 });
[withFee.netFundedMinorUnits, withFee.imputedAprPct]; // => [4_850_000, 119.7484]
```

30% more, but the money is paid back over half a year, so the yearly rate is above 100%. A fee kept back at the start makes it higher again.

<!-- options: McaFactorLoanInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `startDate` | The day the money is paid out. | Always. | Required |
| `advanceAmountMinorUnits` | The amount of the advance, before the fee. | Always. | Required |
| `factorRateMillionths` | The factor times one million: 1.30 is `1_300_000`. 1.00 to 5.00. | Always. | Required |
| `paymentCount` | Number of payments, 1 to 1,500. | Always. | Required |
| `paymentFrequencyDays` | Days between payments, 1 to 365: 7 for weekly. These are calendar days, so with 1 there is a payment on Saturdays and Sundays too. | Always. | Required |
| `originationFeeMinorUnits` | A fee kept back from the money paid out. | There is one. | 0 |
| `holdbackBps` | The part of daily card sales that is kept. Accepted, but not used: the plan has equal payments. For payments that follow sales, give the real ones to `calculateDatedApr` (page 16). | Not today. | Nothing changes |
| `currencyMinorUnits` | Decimals of the currency: 0, 2 or 3. It only comes back in the result. | You show amounts of several currencies. | 2 |
| `roundingMode` | How amounts are rounded (page 5). | Your system rounds in another way. | `'ROUND_HALF_EVEN'` |

<!-- report: McaFactorLoanReport -->
| Field | What it is and when to use it |
|---|---|
| `currencyMinorUnits`, `advanceAmountMinorUnits`, `factorRateMillionths` | From your input. |
| `netFundedMinorUnits` | What the business really gets. |
| `paybackAmountMinorUnits`, `financeChargeMinorUnits` | What it pays back, and that minus what it gets. |
| `regularPaymentMinorUnits`, `finalPaymentMinorUnits` | The payment, and the last one, which takes the rounding. |
| `imputedAprPct`, `imputedAprBps` | The yearly rate, worked out like a TILA APR (page 16). |
| `schedule` | One line per payment. |

<!-- report: McaPaymentRow -->
| Field | What it is and when to use it |
|---|---|
| `period`, `dueDate`, `paymentMinorUnits` | The payment. |
| `remainingPaybackMinorUnits` | What is still to pay. |

## A lease in the books

A company rents a machine for 36 months at $2,000. In its books the lease is a debt (the value of all payments today) and an asset (the right to use the machine). US rule: ASC 842. International rule: IFRS 16.

```js
const machine = { startDate: '2026-01-01', termMonths: 36, monthlyLeasePaymentMinorUnits: 200_000, discountRatePct: 6 };
const finance = evaluateLeaseSchedule(machine);
const operating = evaluateLeaseSchedule({ ...machine, classification: 'OPERATING' });
[finance.initialLeaseLiabilityMinorUnits, finance.initialRouAssetMinorUnits]; // => [6_574_203, 6_574_203]
[finance, operating].map((l) => [l.periods[0].totalLeaseExpenseMinorUnits, l.periods[35].totalLeaseExpenseMinorUnits, l.totalLeaseExpenseMinorUnits]); // => [[215_488, 183_603, 7_200_000], [200_000, 200_000, 7_200_000]]
```

The cost is $72,000 either way. As a finance lease it is higher at the start, as an operating lease it is the same every month.

<!-- options: LeaseScheduleInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `startDate`, `termMonths` | The first day, and the length: 1 to 360 months. | Always. | Required |
| `monthlyLeasePaymentMinorUnits` | The payment, the same every month. | Always. | Required |
| `discountRatePct`, `discountRateBps` | The yearly rate that turns later payments into today's value. Take the rate in the lease, or the rate the company would pay for a loan. | Give one. | Required (refused if both are missing) |
| `classification` | How the cost is spread. | Under US rules most leases of offices and cars are `'OPERATING'`. | `'FINANCE'` |
| `paymentTiming` | When in the month the payment is made. | Rent is usually paid in advance. | `'END_OF_PERIOD'` |
| `initialDirectCostsMinorUnits`, `prepaidLeaseMinorUnits` | Costs of making the lease, and rent paid before it began. Both raise the asset, not the debt. | There are any. | 0 |
| `leaseIncentivesMinorUnits` | Money from the landlord. It lowers the asset. | There is any. | 0 |
| `guaranteedResidualMinorUnits` | An amount paid at the end because the company promised a value of the asset. Enter what you expect to pay, not the full promise. | There is such a promise. | 0 |
| `currencyMinorUnits` | Decimals of the currency: 0, 2 or 3. It only comes back in the result. | You show amounts of several currencies. | 2 |
| `roundingMode` | How amounts are rounded (page 5). | Your system rounds in another way. | `'ROUND_HALF_EVEN'` |

<!-- values: LeaseClassification -->
| Value | What it does | Use it when |
|---|---|---|
| `FINANCE` | Interest on the debt, plus an equal part of the asset every month. The cost falls over time. | The lease is much like a purchase. Under IFRS 16 nearly every lease of a tenant. |
| `OPERATING` | The same cost every month. | All other leases under US rules. |

<!-- values: LeasePaymentTiming -->
| Value | What it does | Use it when |
|---|---|---|
| `END_OF_PERIOD` | The first payment is one month after the start. | Payment in arrears. |
| `BEGINNING_OF_PERIOD` | The first payment is on the first day. With a residual there is one more line at the end for it. | Rent in advance. |

<!-- report: LeaseScheduleReport -->
| Field | What it is and when to use it |
|---|---|
| `classification`, `paymentTiming`, `currencyMinorUnits` | The values used. |
| `initialLeaseLiabilityMinorUnits` | The debt on the first day. |
| `initialRouAssetMinorUnits` | The asset on the first day: debt plus costs plus prepaid rent minus incentives. |
| `straightLineMonthlyExpenseMinorUnits` | The equal monthly cost of an operating lease. |
| `totalLeasePaymentsMinorUnits`, `totalInterestExpenseMinorUnits`, `totalRouAmortizationMinorUnits`, `totalLeaseExpenseMinorUnits` | The sums over the whole lease. |
| `periods` | One line per payment. |

<!-- report: LeasePeriodRow -->
| Field | What it is and when to use it |
|---|---|
| `period`, `dueDate`, `leasePaymentMinorUnits` | The payment. |
| `openingLiabilityMinorUnits`, `interestExpenseMinorUnits`, `liabilityReductionMinorUnits`, `closingLiabilityMinorUnits` | The debt. |
| `rouAmortizationMinorUnits`, `closingRouAssetMinorUnits` | The asset. |
| `totalLeaseExpenseMinorUnits` | The cost for the profit and loss of the month. |

Next: [Warnings and errors](./22-warnings-and-errors.md)
