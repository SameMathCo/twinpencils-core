# 13. Reading the report

## Which field answers which question

| Question | Field |
|---|---|
| What closes the loan on this day? | `summary.payoffQuoteCents` (page 11) |
| What must come in so that the loan is current? | `summary.totalPastDueCents` |
| How many days late? | `highlights.daysPastDue` |
| When is the next bill due, and how much is it? | `summary.nextUpcomingDueDate`, and `remainingDueCents` of the bill with this `dueDate` |
| How was this payment split? | `depositTraces[]` |
| What was paid on this bill, and by which payment? | `bills[].payments` |
| Where does this interest come from? | `accrualLines[]`: each stretch of days with its balance and rate |
| When will the loan be paid off? | `summary.projectedPayoffDate` |
| Is something in the input odd? | `warnings[]` (page 22). **Read it every time.** |
| Can I store the state and go on later? | `closingSnapshot` (page 12) |
| Which numbers go into the disclosure at signing? | `tila` |

```js
import { init, evaluateServicingLoan } from '@samemathco/twinpencils-core';
await init();

const loan = {
  id: 'EX-13',
  name: 'Report',
  startDate: '2026-01-01',
  snapshotDate: '2026-04-20',
  principalCents: 1_000_000,
  annualRatePct: 12,
  termMonths: 12,
  contractPaymentCents: 88_849,
  billingModel: 'DAILY_SIMPLE_INTEREST',
  allocationStrategy: 'FIFO',
  convention: 'ACTUAL_365',
  roundingMode: 'ROUND_HALF_UP',
  deposits: [
    { id: 'P-1', effectiveDate: '2026-02-01', amountCents: 88_849 },
    { id: 'P-2', effectiveDate: '2026-03-04', amountCents: 100_000 },
  ],
};
const report = evaluateServicingLoan(loan);

[report.highlights.daysPastDue, report.summary.totalPastDueCents, report.summary.nextUpcomingDueDate]; // => [19, 77_698, '2026-05-01']
report.bills.slice(0, 4).map((b) => [b.billNo, b.dueDate, b.status, b.remainingDueCents]); // => [[1, '2026-02-01', 'PAID', 0], [2, '2026-03-01', 'PAID', 0], [3, '2026-04-01', 'PARTIAL', 77_698], [4, '2026-05-01', 'UPCOMING', 88_849]]
report.depositTraces[1].billAllocations.map((a) => [a.billNo, a.allocatedInterestCents, a.allocatedPrincipalCents, a.billRemainingAfterCents]); // => [[2, 8481, 80_368, 0], [3, 909, 10_242, 77_698]]
report.accrualLines.map((l) => [l.fromDate, l.toDate, l.days, l.principalCents, l.interestCents]); // => [['2026-01-01', '2026-02-01', 31, 1_000_000, 10_192], ['2026-02-01', '2026-03-04', 31, 921_343, 9390], ['2026-03-04', '2026-04-20', 47, 830_733, 12_837]]
```

The second payment came three days late and was too large. It paid the rest of the March bill, and $111.51 went to the April bill, so $776.98 is still missing there.

## Ask only for what you need

<!-- options: ServicingLoanInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `include` | Only these sections are in the report. The others are missing, not empty. | You evaluate many loans and need a few numbers of each. Always keep `'WARNINGS'`. | All sections |

<!-- values: ServicingReportSection -->
| Value | What it does | Use it when |
|---|---|---|
| `SUMMARY` | `summary`: all totals. | Almost always |
| `HIGHLIGHTS` | `highlights`: status, days past due, what kind of loan it is. | Almost always |
| `WARNINGS` | `warnings` | Always |
| `BILLS` | `bills`: every bill, past and future. | You show a schedule or need the next amount. |
| `DEPOSIT_TRACES` | `depositTraces`: how each payment was split. | You post payments, or compare splits. |
| `ACCRUAL_LINES` | `accrualLines`: the days, balances and rates behind the interest. | Someone asks how the interest came about. |
| `FEE_LEDGER` | `feeLedger`: each dated fee, and what was paid on it. | You use `fees`. |
| `INTEREST_ADJUSTMENTS` | `interestAdjustments` | You use them. |
| `LATE_FEES` | `lateFees`: which late fees are right, missing or too high (page 10). | You set `lateFeeRule`. |
| `AMOUNTS_ASKED` | `amountsAsked`: were the amounts on the statements right (page 10)? | You give `amountsAsked`. |
| `MODIFICATIONS` | `modifications`: the terms of each `MODIFY`. | You use `MODIFY`. |
| `CLOSING_SNAPSHOT` | `closingSnapshot` | You store the state to go on later. |
| `TILA` | `tila`: APR and the disclosure. | You prepare a new loan. |
| `MARKDOWN` | `markdownExplanation`: a short text for people. | You want to show it to someone. |

```js
Object.keys(evaluateServicingLoan({ ...loan, include: ['SUMMARY', 'WARNINGS'] })); // => ['coreVersion', 'loanId', 'loanName', 'snapshotDate', 'summary', 'warnings']
```

<!-- report: ServicingEvaluationReport -->
| Field | What it is and when to use it |
|---|---|
| `certificate` | Only present when `certify: true` is set on the loan or portfolio options. Holds the full `ProofCertificateV1` computed over the unfiltered report (page 14). |
| `highlights`, `summary`, `tila`, `bills`, `depositTraces`, `feeLedger`, `interestAdjustments`, `accrualLines`, `closingSnapshot`, `markdownExplanation`, `warnings`, `lateFees`, `modifications`, `amountsAsked` | The sections of the report. `include` picks them; `amountsAsked` is only there when the input has it. |
| `loanId`, `loanName`, `snapshotDate` | What you put in. |
| `coreVersion` | The version that worked it out. Store it with the numbers. |

## `highlights`: the state in short

<!-- report: ServicingHighlights -->
| Field | What it is and when to use it |
|---|---|
| `daysPastDue`, `isPastDue` | Days since the due date of the oldest bill that is not paid. 0 on the due date itself. |
| `isPaidInFull`, `paidOffDate` | The loan is closed, and since when. |
| `isCanceled` | A `CANCEL` change has undone the loan (page 9). |
| `accrualSuspended` | Interest is stopped on `snapshotDate` (page 9). |
| `hasOpenBills`, `openBillCount` | Bills that are open and not fully paid, past due ones included. |
| `hasOverpayment`, `overpaymentCents` | Money that is left after the payoff. It belongs to the borrower. |
| `maturedBalanceCents` | What is still owed after the last due date. 0 before. Use it to find loans that ran out without being paid. |
| `billingModel`, `allocationStrategy`, `paymentFrequency` | What the loan ran with. `paymentFrequency` can differ from the input after a `FREQUENCY` change. |
| `hasRateOverrides`, `hasPaymentOverrides`, `hasBalanceModifications`, `hasTermExtension`, `hasFees`, `hasRefunds`, `hasInterestOnly`, `hasBalloon`, `hasSkippedPeriods`, `hasDueDateOverrides`, `hasPreBillDays` | `true` when the input has this kind of thing. Use them to sort loans, not to calculate. |

## `summary`: the totals

<!-- report: ServicingSummary -->
| Field | What it is and when to use it |
|---|---|
| `payoffQuoteCents` | Closes the loan on `snapshotDate`. Page 11 has the parts it is made of. |
| `remainingPrincipalCents` | Principal that is owed, without money that was set aside. |
| `accruedInterestToSnapshotCents` | Interest that is owed up to `snapshotDate`, the day itself not counted. |
| `unpaidFeesCents`, `setAsideCents` | Fees that are owed, and amounts that wait until the last bill. |
| `unusedInterestCreditCents`, `unearnedInterestPaidCents`, `originationFeeRebateCents` | What lowers the payoff: a credit that is not used up, interest paid ahead (`AMORTIZED`), the part of the fee that goes back. |
| `perDiemMicroCents` | Interest of one day in millionths of a cent. |
| `payoffAccrualPrincipalCents` | The balance this daily interest runs on. On `AMORTIZED` it is the balance by the schedule. |
| `totalPastDueCents` | What is missing on all bills whose due date has passed. |
| `nextUpcomingDueDate` | The first bill from `snapshotDate` on that is not fully paid. `null` after the last one. |
| `regularPaymentCents`, `currentPaymentCents` | The payment that was signed, and the one in force now. |
| `billsPaid`, `billsTotal`, `lastSatisfiedBillNo` | How many bills are paid and how many there are, and the highest number among the paid ones. A skipped bill of $0 is not counted as paid. |
| `maturityDate` | The due date of the last bill, with all changes. |
| `projectedPayoffDate`, `projectedFinalPaymentCents`, `projectedRemainingPayments` | When the loan ends if each bill from now on is paid on time, the last payment, and how many are left. What is missing now is added to the last payment. |
| `totalPaidCents`, `totalPaidPrincipalCents`, `totalPaidInterestCents`, `totalPaidFeesCents` | Money received up to `snapshotDate`, less returns and refunds, and how it was split. |
| `totalRefundedCents`, `unallocatedOverpaymentCents`, `heldEarlyPaymentsCents` | Money sent back, money left over, and money held for a later due date. |
| `totalForgivenCents`, `writtenOffSmallBalanceCents`, `totalInterestAdjustmentsCents` | What was forgiven, dropped at the end (`smallBalanceCents`), and corrected. |
| `totalScheduledInterestCents`, `totalScheduledFeesCents` | Interest on all bills, past and future. Active fees charged so far, already-paid portions of waived fees, and fees on later bills; an unpaid waived fee is excluded. |
| `lateFeeCreditCents` | Money that paid a late fee and still counted toward a bill (page 10). |

## `bills`: one line for each due date

<!-- report: ServicingBill, BillPaymentSlice -->
| Field | What it is and when to use it |
|---|---|
| `billNo`, `periodStart`, `openDate`, `dueDate` | The number of the bill, the first day of its billing period, the day the bill is written (`preBillDays` before the due date), and the due date. |
| `totalDueCents`, `scheduledInterestCents`, `scheduledPrincipalCents`, `scheduledFeesCents` | What the bill asks for, and the plan for its split. |
| `remainingDueCents`, `totalPaidCents`, `paidInterestCents`, `paidPrincipalCents`, `paidFeesCents` | What is missing, and what was paid. |
| `status` | `PAID`; `PARTIAL`: part of it is paid; `PAST_DUE`: nothing is paid and the due date has passed; `OPEN`: written, not yet late; `UPCOMING`: not written yet. |
| `daysPastDue` | Days since its due date, while something is missing. A `PARTIAL` bill can be late too. |
| `payments`, `splitPayment` | The payments that went into this bill; `true` when there is more than one. |
| `depositId`, `effectiveDate`, `allocatedFeesCents`, `allocatedInterestCents`, `allocatedPrincipalCents`, `totalCents` | Of one such payment: which one, its day, and its split on this bill. |
| `openingBalanceCents`, `balanceModCents`, `closingBalanceCents` | The balance **by the schedule** before and after the bill, and a change of the balance inside its period. For the balance that is really owed use `summary.remainingPrincipalCents`. |
| `annualRatePct`, `annualRateBps` | The rate of this bill. `annualRateBps` is rounded. |
| `changeIds` | The changes that moved this bill or its amount. |
| `lateFeeCreditCents` | The part of `totalPaidCents` that really paid a late fee. |

## `depositTraces`: one line for each payment

<!-- report: DepositAllocationTrace, DepositBillAllocation -->
| Field | What it is and when to use it |
|---|---|
| `depositId`, `effectiveDate`, `channel`, `note`, `refunds` | What you put in. |
| `appliedAsOfSnapshot` | `false`: this payment has no effect in this report yet, or not any more. It is later than `snapshotDate`, held (see `heldUntilDueDate`), returned, or not `active`. A payment that was not yet known on `asKnownOnDate` has no line at all. |
| `active` | `false` when it was returned or switched off. |
| `heldUntilDueDate` | The due date for which the payment is held (`earlyInstallments: 'ON_DUE_DATE'`, page 7). |
| `grossAmountCents`, `refundedCents`, `netAppliedCents` | The payment, what was sent back, and what counted. |
| `allocatedInterestCents`, `allocatedPrincipalCents`, `allocatedFeesCents` | **How it was split.** |
| `excessToPrincipalCents` | The part that went to principal and to no bill. It is also in `allocatedPrincipalCents`. |
| `unallocatedExcessCents` | What was left after everything was paid. |
| `loanPrincipalBeforeCents`, `loanPrincipalAfterCents` | The principal before and after it. |
| `billsTouched`, `billAllocations` | The bills it paid. |
| `billNo`, `dueDate`, `totalCents`, `billRemainingAfterCents` | Of one such bill: which one, how much it got, and what is missing on it afterwards. |

## `accrualLines`: where the interest comes from

One line for each stretch with the same balance and the same rate. Add up `interestCents` and you have the interest paid plus the interest owed, apart from interest that a correction or a change took away (`interestAdjustments`, `FORGIVE`, `SET_ASIDE`, `ADD_TO_PRINCIPAL`). On `AMORTIZED` there is only the stretch since the last due date, because the interest of a bill comes from the schedule and not from the days.

<!-- report: AccrualStretchLine -->
| Field | What it is and when to use it |
|---|---|
| `fromDate`, `toDate`, `days` | The stretch. `toDate` is not counted. |
| `principalCents`, `annualRatePct`, `annualRateBps`, `convention` | The balance, the rate and the day count of the stretch. |
| `interestCents` | The interest of the stretch. |
| `note` | What kind of stretch it is, in words. |

```js
const sum = (list) => list.reduce((total, n) => total + n, 0);
sum(report.accrualLines.map((l) => l.interestCents)); // => 32_419
report.summary.totalPaidInterestCents + report.summary.accruedInterestToSnapshotCents; // => 32_419
```

## The smaller sections

<!-- report: ServicingFeeRecord -->
| Field | What it is and when to use it |
|---|---|
| `id`, `effectiveDate`, `amountCents`, `kind`, `waivedDate` | The fee as you gave it. |
| `paidCents`, `paidByDepositIds`, `remainingUnpaidCents` | What was paid on it, by which payments, and what is missing. |

<!-- report: ServicingInterestAdjustmentRecord -->
| Field | What it is and when to use it |
|---|---|
| `id`, `effectiveDate`, `amountCents`, `reason` | The correction as you gave it. |
| `appliedAsOfSnapshot` | `false` when it is later than `snapshotDate`. |

<!-- report: ServicingModificationRecord -->
| Field | What it is and when to use it |
|---|---|
| `id`, `effectiveDate`, `firstDueDate` | Which `MODIFY` it is, and where its schedule begins. |
| `newPrincipalCents`, `setAsideCents`, `annualRatePct` | The balance that bears interest from then on, what waits, and the rate. |
| `paymentCents`, `payments`, `lastPaymentCents`, `lastDueDate` | The new payment, how many, the last one, and when. **Compare these with the signed agreement.** |
| `totalRemainingInterestCents` | The interest of the new schedule if it is paid on time. |

<!-- report: ServicingWarning -->
| Field | What it is and when to use it |
|---|---|
| `code` | What it is about. Page 22 lists all codes and what to do. |
| `id`, `date` | The change, payment or fee it is about, and its day, when there is one. |
| `message` | The warning in a sentence. It can change from version to version, so test `code` and not this text. |

<!-- report: TilaDisclosure, TilaPaymentRow -->
| Field | What it is and when to use it |
|---|---|
| `annualPercentageRatePct`, `annualPercentageRateBps` | The APR by Appendix J of Regulation Z. |
| `financeChargeCents`, `prepaidFinanceChargeCents` | All costs of the credit, and the part paid at the start (`originationFeeCents`). |
| `amountFinancedCents`, `totalOfPaymentsCents` | The loan amount without the prepaid part, and the sum of all payments. |
| `paymentCount`, `paymentSchedule` | How many payments, and each of them. |
| `paymentNumber`, `paymentDate`, `paymentAmountCents`, `principalCents`, `interestCents`, `feesCents`, `balanceCents` | Of one payment: its number, day, amount, split, and the balance after it. |
| `formattedDocument` | The disclosure as plain text. It is not a finished disclosure: have the final form checked by your lawyers. |

`tila` describes the loan as it was signed. Changes that were agreed later are not in it (page 6 shows which options count as signed).

Next: [checking the numbers of another system](./14-verify.md).
