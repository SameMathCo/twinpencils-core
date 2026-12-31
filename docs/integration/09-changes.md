# 9. Changes after signing

Everything that was agreed after the loan started goes into `changes`: one entry for each agreement, each with the day it was agreed. The library then replays the loan with the old terms before that day and the new ones after it. You never edit the signed terms themselves.

## What was agreed, and which change it is

| What was agreed | `type` |
|---|---|
| No payment in May | `SKIP` |
| The due date moves to the 15th | `DUE_DATE` |
| $600 a month for three months | `PAYMENT` |
| The rate goes down to 9%, for good or for a while | `RATE` |
| Six more months to pay | `TERM` |
| Payments every two weeks from now on | `FREQUENCY` |
| No interest from today, and later: interest again | `ACCRUAL_SUSPEND`, `ACCRUAL_RESUME` |
| Part of the debt is dropped, or a settlement for less than is owed | `FORGIVE` |
| The missed payments move to the end and the account is current again | `RE_AGE` |
| The unpaid interest becomes principal | `ADD_TO_PRINCIPAL` |
| $2,000 waits without interest until the last payment | `SET_ASIDE` |
| A new agreement with a new payment, rate and number of payments | `MODIFY` |
| The loan is undone and all money goes back | `CANCEL` |

Use the smallest change that says what was agreed. A lower payment for three months is `PAYMENT`, not `MODIFY`. One signed paper that changes several things at once is one `MODIFY`, not four changes.

<!-- options: ServicingChange/* -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `type` | Picks the change. | Always | Required |
| `id` | Your number for it. The bills it touched name it in `bills[].changeIds`. | Always. Unique in the list. | Required |
| `effectiveDate` | **The day it was agreed,** not the bill it is for. Bills due before that day keep their amounts. A change with a date after `snapshotDate` is left out without a warning (page 3). | Always | Required |
| `enteredDate` | The day your system learned of it (page 3). | You want to repeat an old statement. | Known from `effectiveDate` |

All examples use this loan. The payments of February, March and April came on time.

```js
import { init, evaluateServicingLoan, findModificationTerms } from '@samemathco/twinpencils-core';
await init();

const loan = {
  id: 'EX-9',
  name: 'Changes',
  startDate: '2026-01-01',
  snapshotDate: '2026-04-25',
  principalCents: 1_000_000,
  annualRatePct: 12,
  termMonths: 12,
  contractPaymentCents: 88_849,
  billingModel: 'DAILY_SIMPLE_INTEREST',
  allocationStrategy: 'FIFO',
  convention: 'ACTUAL_365',
  roundingMode: 'ROUND_HALF_UP',
};
const pay = (effectiveDate) => ({ id: `P-${effectiveDate}`, effectiveDate, amountCents: 88_849 });
const onTime = ['2026-02-01', '2026-03-01', '2026-04-01'].map(pay);
const change = (...changes) => evaluateServicingLoan({ ...loan, deposits: onTime, changes: changes.map((c, i) => ({ id: `C${i + 1}`, effectiveDate: '2026-04-25', ...c })) });
/** The first, second and last bill after April, and how many there are. */
const ahead = (...changes) => {
  const next = change(...changes).bills.slice(3).map((b) => b.totalDueCents);
  return [next[0], next[1], next.at(-1), next.length];
};
ahead(); // => [88_849, 88_849, 88_552, 9]
```

## A month off, or another date

<!-- options: ServicingChange/SKIP -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `dueDate` | The due date of the bill that is skipped. It has to be a due date of the loan. For two months, write two changes. | Always | Required |
| `interest` | What happens to the interest of the skipped month. | The agreement says something else than the default. | `'NEXT_PAYMENTS'` |
| `extendTerm` | `true` adds a bill at the end for the skipped one. `false` keeps the end date, and the last bill takes the whole amount. | The end date may not move. | `true` |

<!-- values: SkipInterestRule -->
| Value | What it does | Use it when |
|---|---|---|
| `NEXT_PAYMENTS` | The interest waits. The next payments pay it before any principal. Their amount stays the same. | "Interest continues to accrue." The usual case. |
| `NEXT_BILL` | The next bill asks for it on top of the regular payment. | The borrower has to pay the interest of the skipped month right after it. |
| `AT_END` | It waits for the last bill. The payments until then are split as if there had been no skip. | The interest was deferred to the end. |
| `WAIVED` | It is not charged at all. | The month was a gift. |

```js
const skip = (more) => ({ type: 'SKIP', dueDate: '2026-05-01', ...more });
ahead(skip()); // => [0, 88_849, 96_862, 10]
ahead(skip({ extendTerm: false })); // => [0, 88_849, 184_734, 9]
ahead(skip({ interest: 'NEXT_BILL' })); // => [0, 96_352, 88_733, 10]
ahead(skip({ interest: 'WAIVED' })); // => [0, 88_849, 88_733, 10]
['NEXT_PAYMENTS', 'AT_END'].map((interest) => change(skip({ interest })).bills[4].scheduledInterestCents); // => [15_256, 7753]
```

A skip that was agreed after the bill was already due is not applied, with the warning `CHANGE_AFTER_DUE_DATE`. If both sides agree that it counts from the due date, write that date as `effectiveDate` and the real day as `enteredDate`.

<!-- options: ServicingChange/DUE_DATE -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `dueDate` | The due date that moves. All bills after it move along. | Always | Required |
| `newDueDate` | The new date of that bill. Its period gets longer or shorter, and its interest follows the billing model. | Always | Required |
| `dueDay` | The day of the month for the bills after it, 1 to 31. It has to fit `newDueDate`. | The bills fall on the 29th to 31st and the new date is in a short month. | The day of `newDueDate` |

To move **one** bill only, use `dueDateOverrides` on the loan (page 3).

```js
change({ type: 'DUE_DATE', dueDate: '2026-05-01', newDueDate: '2026-05-15' }).bills.slice(3, 6).map((b) => b.dueDate); // => ['2026-05-15', '2026-06-15', '2026-07-15']
change({ type: 'DUE_DATE', dueDate: '2026-06-01', newDueDate: '2026-06-30', dueDay: 31 }).bills.slice(3, 7).map((b) => b.dueDate); // => ['2026-05-01', '2026-06-30', '2026-07-31', '2026-08-31']
```

## Another payment, rate, term or frequency

<!-- options: ServicingChange/PAYMENT -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `paymentCents` | The new amount. | Always | Required |
| `firstDueDate` | The first bill with the new amount: the first one due on or after this date. | Always | Required |
| `lastDueDate` | The last bill with it. After that the old amount is back. | The lower payment is for some months only. | It stays |

What the lower payment does not cover is added to the last bill. If the loan should end later instead, add a `TERM` change.

<!-- options: ServicingChange/RATE -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `annualRatePct`, `annualRateBps` | The new rate. `annualRatePct` wins when both are there. | Always one of them | Required (refused if both are missing) |
| `until` | The first day that is back at the old rate. | The rate is lower for some months. | The rate stays |
| `payment` | What happens to the payment. | The agreement keeps the payment, or a law sets it. | `'RECALCULATE'` |
| `firstDueDate` | The first bill with the recalculated payment. No effect with `payment: 'KEEP'`. | The new payment starts later than the new rate. | The first bill due after `effectiveDate` |
| `ignoreFloor`, `ignoreCap` | This change may go past `rateFloorBps` or `rateCapBps`. | A law goes ahead of the limits in the agreement. | `false` |

<!-- values: RateChangePaymentRule -->
| Value | What it does | Use it when |
|---|---|---|
| `RECALCULATE` | A new level payment that ends the loan on the same date. | An adjustable rate, or a permanent change. |
| `KEEP` | The payment stays. The loan ends with a smaller or larger last bill. | "Your payment will not change." |
| `REDUCE_BY_INTEREST_SAVED` | Each bill goes down by exactly the interest that the lower rate saves on it. The principal schedule stays. | The 6% limit for service members (SCRA), which asks for this. |

```js
const rate = (more) => ({ type: 'RATE', annualRatePct: 6, ...more });
ahead(rate()); // => [86_996, 86_996, 86_996, 9]
ahead(rate({ payment: 'KEEP' })); // => [88_849, 88_849, 71_829, 9]
ahead(rate({ payment: 'REDUCE_BY_INTEREST_SAVED' })); // => [88_098, 85_387, 88_106, 9]
ahead(rate({ until: '2026-07-01' })); // => [86_996, 86_996, 88_526, 9]
```

`RECALCULATE` uses only events known on `effectiveDate` and future rate changes planned for after `snapshotDate` never alter today's `AMORTIZED` payoff quote (a rate change scheduled for tomorrow leaves today's open bill and payoff unchanged until that day arrives, #371).

<!-- options: ServicingChange/TERM -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `addPayments` | How many payments are added at the end. | Always | Required |
| `payment` | `'KEEP'` keeps the amount. `'RECALCULATE'` spreads what is left over all payments. | More time should mean a lower payment. | `'KEEP'` |
| `firstDueDate` | The first bill with the recalculated payment. | The new payment starts later. | The first bill due after `effectiveDate` |

<!-- values: TermChangePaymentRule -->
| Value | What it does | Use it when |
|---|---|---|
| `KEEP` | The amount stays. The added bills only ask for what is still open then, which is $0 on a loan that is on schedule. | The time is needed for skipped or lower payments. |
| `RECALCULATE` | A new, lower level payment over all payments that are left. | "Your payment goes down to ..." |

<!-- options: ServicingChange/FREQUENCY -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `paymentFrequency` | The new rhythm (page 6). | Always | Required |
| `firstDueDate` | The first bill in the new rhythm, after `effectiveDate`. Bills due before `effectiveDate` stay. | Always | Required |
| `dueDay` | The day of the month for later bills. | The new rhythm is `'MONTHLY'` and bills fall on the 29th to 31st. | The day of `firstDueDate` |
| `dueDays` | The two days of the month. | The new rhythm is `'SEMI_MONTHLY'`. | Taken from `firstDueDate` |
| `payment` | `'RECALCULATE'`: a new level payment that ends the loan at about the same time. `'KEEP'`: the old amount, now at the new rhythm. | The borrower wants to pay the same amount more often and finish early. | `'RECALCULATE'` |
| `payments` | The number of payments in the new rhythm. | The agreement names it. | As many as fit until the old end date |
| `paymentCents` | The new amount. The number of payments follows from it. | The agreement names it. | Calculated |
| `reason` | A note. | You want to name the reason. | Nothing |

```js
ahead({ type: 'PAYMENT', paymentCents: 60_000, firstDueDate: '2026-05-01', lastDueDate: '2026-07-01' }); // => [60_000, 60_000, 181_387, 9]
ahead({ type: 'PAYMENT', paymentCents: 60_000, firstDueDate: '2026-05-01', lastDueDate: '2026-07-01' }, { type: 'TERM', addPayments: 1 }); // => [60_000, 60_000, 93_481, 10]
ahead({ type: 'TERM', addPayments: 6 }); // => [88_849, 88_849, 0, 15]
ahead({ type: 'TERM', addPayments: 6, payment: 'RECALCULATE' }); // => [54_870, 54_870, 54_876, 15]
ahead({ type: 'FREQUENCY', paymentFrequency: 'BI_WEEKLY', firstDueDate: '2026-05-08' }); // => [44_465, 44_465, 44_466, 18]
```

## No interest for a while

<!-- options: ServicingChange/ACCRUAL_SUSPEND -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `reason` | A note. From `effectiveDate` on, the rate is 0% until an `ACCRUAL_RESUME`. The interest from before stays owed, and the bills stay due. | Interest was stopped: a charge-off, a court order, a goodwill period. | Nothing |

<!-- options: ServicingChange/ACCRUAL_RESUME -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `reason` | A note. From `effectiveDate` on, the loan's own rate is back. Without a suspension before it, you get the warning `ACCRUAL_RESUME_NOT_SUSPENDED`. | Interest starts again. | Nothing |

## Less debt

<!-- options: ServicingChange/FORGIVE -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `principalCents` | Takes this much off the principal, at most what is left. The regular payment stays, and the loan ends earlier. | Part of the principal was dropped. | Nothing |
| `interestCents` | Takes this much off the unpaid interest. More than is owed waits and lowers the interest of the next bills. | Interest was dropped after a complaint or an outage. | Nothing |
| `feesCents` | Takes this much off the unpaid fees, the oldest first. To drop **one** fee, use its `waivedDate` (page 10). | Fees were dropped in one sum. | Nothing |
| `forgiveRemaining` | `true` drops everything that is left **after the payments of that day,** and the loan is closed. | A settlement: "we accept $5,000 and close the account". | `false` |
| `reason` | A note. | You want to name the reason. | Nothing |

An entry without an amount and without `forgiveRemaining` does nothing and emits `NO_OP_CHANGE`. All dropped money is in `summary.totalForgivenCents`, which is the number to look at for tax forms. It does not say which part was principal, interest or fees: keep that from your entries.

<!-- options: ServicingChange/CANCEL -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `reason` | A note. The loan is undone from its first day: nothing is owed, and everything the borrower paid is in `summary.unallocatedOverpaymentCents`, ready to be sent back. | A rescission, or a purchase that was undone. For a loan that is only closed, use `FORGIVE`. | Nothing |

```js
const settled = evaluateServicingLoan({
  ...loan,
  deposits: [...onTime, { id: 'SETTLE', effectiveDate: '2026-04-25', amountCents: 500_000 }],
  changes: [{ type: 'FORGIVE', id: 'C1', effectiveDate: '2026-04-25', forgiveRemaining: true }],
});
[settled.summary.payoffQuoteCents, settled.summary.totalForgivenCents, settled.highlights.paidOffDate]; // => [0, 266_699, '2026-04-25']

const undone = change({ type: 'CANCEL' }).summary;
[undone.payoffQuoteCents, undone.unallocatedOverpaymentCents]; // => [0, 266_547]
```

## Catching up after missed payments

These three are for a loan that is behind. None of them makes the debt smaller.

<!-- options: ServicingChange/RE_AGE -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `moveMissedToEnd` | `true`: the missed bills go to $0 and the same number of new bills is added at the end. `false`: no bills are added, and the last one asks for all missed money. Either way the loan is current from `effectiveDate` on. On `MONTHLY_ON_BALANCE` with `regularPaymentsCountFrom: 'DUE_DATE'`, cleared missed principal resumes bearing interest from `effectiveDate` onward (#361). | The end date may not move. | `true` |
| `reason` | A note. | You want to name the reason. | Nothing |

<!-- options: ServicingChange/ADD_TO_PRINCIPAL -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `interestCents` | How much unpaid interest becomes principal: cents, or `'ALL'`. From then on interest is charged on it. More than is there is cut, with the warning `ADD_TO_PRINCIPAL_CAPPED`. | Always. Write 0 for fees only. | Required |
| `feesCents` | How much of the unpaid fees becomes principal: cents, or `'ALL'`. | The agreement adds fees too. | 0 |
| `reason` | A note. | You want to name the reason. | Nothing |

This change does not make the account current: the principal part of the missed bills is still due. Add a `RE_AGE` of the same day if the agreement does both.

<!-- values: AddToPrincipalAmount -->
| Value | What it does | Use it when |
|---|---|---|
| `ALL` | Everything that is unpaid on that day. | You don't want to work out the amount yourself. |

<!-- options: ServicingChange/SET_ASIDE -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `principalCents` | Principal that waits without interest. It is part of the payoff. | The agreement defers principal. | Nothing |
| `interestCents` | Unpaid interest that waits the same way. | The agreement defers interest. | Nothing |
| `dueOn` | When it is due. There is one value, `'LAST_BILL'`. | Never needed. | `'LAST_BILL'` |
| `reason` | A note. | You want to name the reason. | Nothing |

<!-- values: SetAsideDueOn -->
| Value | What it does | Use it when |
|---|---|---|
| `LAST_BILL` | It is paid after the principal that bears interest, by the last bills. | Always |

The loan again, now looked at on May 20 with only the February payment made. Three bills are missed.

```js
const behind = (...changes) => {
  const r = evaluateServicingLoan({
    ...loan,
    snapshotDate: '2026-05-20',
    deposits: [pay('2026-02-01')],
    changes: changes.map((c, i) => ({ id: `C${i + 1}`, effectiveDate: '2026-05-10', ...c })),
  });
  return { daysPastDue: r.highlights.daysPastDue, principal: r.summary.remainingPrincipalCents, payoff: r.summary.payoffQuoteCents, bills: r.bills.length, last: r.bills.at(-1).totalDueCents };
};
behind(); // => { daysPastDue: 80, principal: 921_343, payoff: 954_057, bills: 12, last: 92_786 }
behind({ type: 'RE_AGE' }); // => { daysPastDue: 0, principal: 921_343, payoff: 954_057, bills: 15, last: 119_155 }
behind({ type: 'RE_AGE', moveMissedToEnd: false }); // => { daysPastDue: 0, principal: 921_343, payoff: 954_057, bills: 12, last: 379_650 }
behind({ type: 'ADD_TO_PRINCIPAL', interestCents: 'ALL' }); // => { daysPastDue: 80, principal: 951_028, payoff: 954_155, bills: 12, last: 119_331 }
behind({ type: 'ADD_TO_PRINCIPAL', interestCents: 'ALL' }, { type: 'RE_AGE' }); // => { daysPastDue: 0, principal: 951_028, payoff: 954_155, bills: 15, last: 119_396 }
behind({ type: 'SET_ASIDE', principalCents: 200_000 }); // => { daysPastDue: 80, principal: 721_343, payoff: 953_400, bills: 12, last: 78_298 }
```

## A new agreement in one step

`MODIFY` replaces all bills after `effectiveDate` with a new schedule: rate, payment and number of payments together.

<!-- options: ServicingChange/MODIFY -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `firstDueDate` | The first bill of the new schedule. | Always | Required |
| `payments` | How many payments it has. | The agreement names the number. | Follows from `paymentCents` |
| `paymentCents` | The new payment. With `payments` as well, the last bill takes the difference. | The agreement names the amount. | Calculated from `payments` |
| `annualRatePct`, `annualRateBps` | The new rate. `annualRatePct` wins when both are there. | The rate changes. | The rate stays |
| `unpaidInterest` | What happens to the interest that is unpaid on that day. | The agreement does not simply keep it. | `'KEEP'` |
| `pastDueBills` | What happens to the missed bills. | The new agreement replaces them. | `'KEEP'` |
| `setAsideCents` | Principal that waits without interest until the last bill, as with `SET_ASIDE`. | The agreement defers principal. | 0 |
| `ignoreFloor`, `ignoreCap` | The new rate may go past `rateFloorBps` or `rateCapBps`. | The new agreement does not keep the limits. | `false` |
| `reason` | A note. | You want to name the reason. | Nothing |

One of `payments` and `paymentCents` is needed.

<!-- values: ModifyUnpaidInterestRule -->
| Value | What it does | Use it when |
|---|---|---|
| `KEEP` | It stays owed, without interest on it, and the new payments pay it first. | The agreement does not add it to principal. |
| `ADD_TO_PRINCIPAL` | It becomes principal and bears interest. | "The unpaid interest is added to the principal balance." |
| `FORGIVE` | It is dropped and counted in `summary.totalForgivenCents`. | "The unpaid interest is waived." |

<!-- values: ModifyPastDueBillsRule -->
| Value | What it does | Use it when |
|---|---|---|
| `KEEP` | The missed bills stay due and late. The new schedule covers only the rest. | The borrower still has to pay them. |
| `CLEAR` | The missed bills go to $0 and their money is part of the new schedule. The loan is current. | The new agreement starts over. This is what most hardship agreements mean. |

`report.modifications` has one record for each `MODIFY`, with the new principal, payment, last due date and last payment. **Compare it with the signed paper** before you send the agreement or book it (page 13).

```js
const agreement = { type: 'MODIFY', id: 'M1', effectiveDate: '2026-05-10', firstDueDate: '2026-06-10', annualRatePct: 6, payments: 24, unpaidInterest: 'ADD_TO_PRINCIPAL', pastDueBills: 'CLEAR' };
const missed = { ...loan, snapshotDate: '2026-05-10', deposits: [pay('2026-02-01')] };
const { newPrincipalCents, paymentCents, lastDueDate, lastPaymentCents } = evaluateServicingLoan({ ...missed, changes: [agreement] }).modifications[0];
[newPrincipalCents, paymentCents, lastDueDate, lastPaymentCents]; // => [951_028, 42_157, '2028-05-10', 42_156]
```

### Finding terms for a payment the borrower can afford

`findModificationTerms` starts from the payment and looks for the terms. It lowers the rate first, then adds payments, then sets principal aside, and stops as soon as the payment is low enough. `proposedChange` is a finished `MODIFY`.

<!-- options: FindModificationTermsInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `loan` | The loan with its payments so far, as for `evaluateServicingLoan`. | Always | Required |
| `effectiveDate`, `firstDueDate` | The day of the new agreement and its first due date. | Always | Required |
| `targetPaymentCents` | The payment to reach. | Always | Required |
| `minAnnualRatePct` | The lowest rate you may offer. | The rate may go down. | The rate stays |
| `maxAddedPayments` | How many payments may be added. | The loan may get longer. | 0 |
| `maxTotalPayments` | The most payments the new schedule may have in all. | A rule limits the total. | No limit beyond `maxAddedPayments` |
| `maxSetAsideCents` | How much principal may be set aside. | You may defer principal. | 0 |
| `unpaidInterest`, `pastDueBills` | What happens to unpaid interest and to the bills past due, as in a `MODIFY` change. | The offer drops them or adds them to the principal. | `'KEEP'` for both |
| `rateStepBps` | The steps in which the rate goes down. 25 tries quarter percents. | You only offer round rates. | 1 (0.01%) |

<!-- report: FindModificationTermsReport -->
| Field | What it is and when to use it |
|---|---|
| `reachedTarget` | `false` means that even the farthest terms you allowed are above the target. The rest of the report then shows those terms. **Look at it first.** |
| `targetPaymentCents`, `achievedPaymentCents` | What you asked for and what the terms give. |
| `annualRatePct`, `payments`, `setAsideCents` | The terms it found. |
| `newPrincipalCents` | The principal the new payments are calculated on. |
| `lastDueDate`, `lastPaymentCents` | The end of the new schedule. The last payment includes what was set aside. |
| `totalRemainingInterestCents` | All interest from here to the end, to compare offers. |
| `proposedChange` | The change to put into `changes` when the borrower agrees. |
| `loanId`, `coreVersion` | For your records. |

```js
const find = (targetPaymentCents) =>
  findModificationTerms({ loan: missed, effectiveDate: '2026-05-10', firstDueDate: '2026-06-10', targetPaymentCents, minAnnualRatePct: 6, maxAddedPayments: 24, maxSetAsideCents: 200_000, unpaidInterest: 'ADD_TO_PRINCIPAL', pastDueBills: 'CLEAR' });
const terms = find(35_000);
[terms.reachedTarget, terms.annualRatePct, terms.payments, terms.setAsideCents, terms.achievedPaymentCents]; // => [true, 6, 30, 0, 34_223]
const tooLow = find(15_000);
[tooLow.reachedTarget, tooLow.annualRatePct, tooLow.payments, tooLow.setAsideCents, tooLow.achievedPaymentCents]; // => [false, 6, 32, 200_000, 25_461]
```

## Principal that goes up or down without an agreement

`balanceModifications` on the loan moves the principal by hand. It is for money, not for terms.

<!-- options: ServicingLoanInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `changes` | What was agreed after signing, one entry for each agreement. | Something was agreed after signing. | No changes |
| `balanceModifications` | Amounts that raise or lower the principal on a day. | More money was paid out to the borrower, or a wrong balance is corrected. For principal that is given up, use `FORGIVE`: it is counted as forgiven. For money from the borrower, use `deposits`. | None |

<!-- options: ServicingBalanceMod -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `id` | Your number for it. | Always | Required |
| `effectiveDate` | The day the principal moves. | Always | Required |
| `amountCents` | Plus raises the principal, minus lowers it. | Always | Required |
| `plannedAtOrigination` | `true` puts it into the disclosure: a second payout that was fixed at signing. | A loan that is paid out in parts. | `false` |
| `reason` | A note. | You want to name the reason. | Nothing |
| `enteredDate` | The day your system learned of it (page 3). | You want to repeat an old statement. | Known from `effectiveDate` |

## When several things happen on one day

The order in the list does not matter, with two exceptions at the end of this list. The library works through a day like this:

1. Amounts that are forgiven (`FORGIVE` with an amount)
2. `ADD_TO_PRINCIPAL`, `SET_ASIDE`
3. `RE_AGE`
4. `balanceModifications`, and the bill that is due that day
5. Fees and interest adjustments
6. Payments
7. `FORGIVE` with `forgiveRemaining`, then the new payment after `RATE`, `TERM` and `PAYMENT`, then `MODIFY`

So money that arrives on the day of an agreement is counted before the new payment is calculated, and a settlement drops only what the payment of that day left open. The two exceptions: payments of the same day, and two `MODIFY` of the same day, are taken in the order of the list. The reasons are in [decision 0011](../decisions/0011-same-day-event-order.md).

Next: [fees](./10-fees.md).
