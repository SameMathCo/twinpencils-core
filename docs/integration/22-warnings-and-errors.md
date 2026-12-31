# 22. Warnings and errors

There are three ways in which the library tells you that something is not right, and one in which it doesn't.

| What happens | What it means | What to do |
|---|---|---|
| The call throws an error | The input can't be right. There is no result. | Fix the input. |
| `report.warnings` has entries | There is a result, but some input was not used, or was used in a special way. | Read every entry. Decide once per code what your system does. |
| The result says that it is a failure | A few functions answer instead of throwing: `calculateFixedMonthly` (`ok: false`), `validateTransactionLog` and `replayFeeLedger` (`status`), and the portfolio functions for each loan (`status: 'ERROR'`). | Look at `ok` or `status` before you use a number. |
| Nothing | A setting is accepted, but your model does not use it. | See "Accepted without a word" at the end. |

```js
import { init, evaluateServicingLoan } from '@samemathco/twinpencils-core';
await init();

const loan = {
  id: 'EX-22', name: 'Warnings', startDate: '2026-01-01', snapshotDate: '2026-05-10',
  principalCents: 1_000_000, termMonths: 12, annualRatePct: 12, contractPaymentCents: 88_849,
  billingModel: 'DAILY_SIMPLE_INTEREST', convention: 'ACTUAL_365', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO',
};
const run = (more) => evaluateServicingLoan({ ...loan, ...more });
const codes = (more) => run(more).warnings.map((w) => w.code);
const pay = (effectiveDate, amountCents = 88_849) => ({ id: `P-${effectiveDate}`, effectiveDate, amountCents });
const change = (type, more) => ({ changes: [{ id: 'C-1', type, effectiveDate: '2026-03-10', ...more }] });
```

A warning has a `code` for your program, a `message` for a person, and the `id` and `date` of the item it is about, when there is one. Page 13 has the table of these fields.

```js
const [first] = run(change('RATE', { annualRatePct: 15 })).warnings.concat(run({ rateCapBps: 1_300, ...change('RATE', { annualRatePct: 15 }) }).warnings);
[first.code, first.message]; // => ['RATE_CLAMPED_TO_CAP', 'Rate 15.0000% exceeds rateCapBps (1300 bps); lowered to 13.0000%.']
```

## All warnings

"Used" says whether the number in your input is in the result. A certified report can have warnings: the certificate says that the report adds up, not that all input was used.

<!-- warnings -->
| Code | When it comes | Used? | What to do |
|---|---|---|---|
| `CHANGE_AFTER_DUE_DATE` | A `SKIP` or `DUE_DATE` was agreed after the due date of its bill. | No | For an agreement that counts back, set `effectiveDate` to the due date and `enteredDate` to the real day. |
| `SKIP_ALREADY_PAID` | The bill to skip was already paid. | No | Skip the next open bill instead. |
| `RE_AGE_NOTHING_MISSED` | A `RE_AGE` on a day when nothing was past due. | Nothing to do | Check the date: it must be the day of the agreement, after the missed bill. |
| `RE_AGE_NO_BILL_LEFT` | A `RE_AGE` with `moveMissedToEnd: false` after the last due date. | No | Use `moveMissedToEnd: true`, or a `MODIFY` with new bills. |
| `ACCRUAL_RESUME_NOT_SUSPENDED` | Interest is started again, but it was never stopped. | Nothing to do | The `ACCRUAL_SUSPEND` is missing or has a later date. |
| `ADD_TO_PRINCIPAL_CAPPED` | More interest or fees should go into the principal than are open. | Only what is there | Leave the amount out to take all of it, or use the open amount from the report. |
| `RATE_CLAMPED_TO_CAP` | A new rate is above `rateCapBps`. | At the cap | Right for an adjustable rate. If the change may go past the cap, set `ignoreCap: true`. |
| `RATE_CLAMPED_TO_FLOOR` | A new rate is below `rateFloorBps`. | At the floor | For a rate a law sets, use `ignoreFloor: true`. |
| `FIRST_DUE_DATE_IGNORED` | `REDUCE_BY_INTEREST_SAVED` together with `firstDueDate`. | Without the date | Leave `firstDueDate` out: this rule starts at once. |
| `UNUSED_PAYMENT_OVERRIDE` | `paymentOverrides` has a number no bill has. | No | Count the bills again. After a hand-over they start at 1 again (page 12). |
| `UNUSED_DUE_DATE_OVERRIDE` | `dueDateOverrides` has a number no bill has. | No | Count the bills again, as for `UNUSED_PAYMENT_OVERRIDE`. |
| `PER_TERM_FEES_NOT_CARRIED_AFTER_AGREEMENT` | A `MODIFY` or `FREQUENCY` replaced bills that had fees in `perTermFees`. | Not on the new bills | If the fee goes on, charge it with a date in `fees`. |
| `PER_TERM_FEE_FINANCE_CHARGE_ASSUMED` | A fee in `perTermFees` does not say if it is a finance charge. | Counted as one in the TILA numbers | Say `financeCharge: true` or `false`. |
| `LATE_FEE_COUNTED_ON_BILL` | A payment paid a late fee and still closed the bill in full, although the principal got less. | Yes | Nothing: it keeps a late fee from making the next bill late. The balance still holds the amount of the fee (page 10). |
| `PAYMENT_BEFORE_START` | A payment is dated before `startDate`. | Yes, as principal | Check both dates. After a hand-over leave old payments out. |
| `INTEREST_CREDIT_EXCEEDS_BALANCE` | A credit of interest is larger than everything still owed. | Up to what is owed | Pay the rest to the customer. |
| `POST_PAYOFF_INTEREST_CREDIT` | A credit of interest is dated after the payoff. | In the interest numbers only | Money goes back through a `refunds` entry of the deposit (page 8). |
| `OPENING_RATE_OVERRIDES_CONTRACT_RATE` | `opening.currentAnnualRatePct` is not the loan's rate. | The one in `opening` | Right when the rate had changed before the hand-over. |
| `EVENT_ON_OR_BEFORE_OPENING` | A payment, fee, balance mod, or change is dated on or before `opening.asOf`. | Warned (may double-count) | Remove events already reflected in `opening` (page 12). |
| `WAIVED_FEE_ALREADY_PAID` | `waivedDate` is set on a fee that was already paid. | No | Record a refund or credit instead of waiving a paid fee (page 10). |
| `CHANGE_EXCEEDS_BALANCE` | A `SET_ASIDE` or `FORGIVE` requested more principal than remains. | Clamped to remaining | Check the amount against remaining principal before applying the change. |
| `NO_OP_CHANGE` | A `FORGIVE` names no amount (all zero/omitted). | Nothing changed | Supply at least one non-zero bucket or remove the change. |
| `SKIPPED_PERIOD_OUT_OF_RANGE` | `skippedPeriods` contains a bill number that does not exist on the loan. | No | Renumber to match existing bills (after a hand-over, `1` is the first bill after `asOf`). |
| `CHANGE_AFTER_SNAPSHOT` | A change has an `effectiveDate` after `snapshotDate` (other than `RATE` / accrual pause). | No (not yet agreed) | Advance `snapshotDate` or move `effectiveDate` to the agreement day (page 3). |

Here is each of them once:

```js
codes({ rateCapBps: 1_300, ...change('RATE', { annualRatePct: 15 }) }); // => ['RATE_CLAMPED_TO_CAP']
codes({ rateFloorBps: 1_000, ...change('RATE', { annualRatePct: 6 }) }); // => ['RATE_CLAMPED_TO_FLOOR']
codes(change('RATE', { annualRatePct: 6, payment: 'REDUCE_BY_INTEREST_SAVED', firstDueDate: '2026-05-01' })); // => ['FIRST_DUE_DATE_IGNORED']
codes(change('SKIP', { dueDate: '2026-03-01' })); // => ['CHANGE_AFTER_DUE_DATE']
codes({ deposits: [pay('2026-02-01'), pay('2026-02-20')], ...change('SKIP', { effectiveDate: '2026-02-25', dueDate: '2026-03-01' }) }); // => ['SKIP_ALREADY_PAID']
codes({ deposits: [pay('2026-02-01'), pay('2026-03-01')], ...change('RE_AGE') }); // => ['RE_AGE_NOTHING_MISSED']
codes({ snapshotDate: '2027-03-10', ...change('RE_AGE', { effectiveDate: '2027-02-10', moveMissedToEnd: false }) }); // => ['RE_AGE_NO_BILL_LEFT']
codes(change('ACCRUAL_RESUME')); // => ['ACCRUAL_RESUME_NOT_SUSPENDED']
codes(change('ADD_TO_PRINCIPAL', { interestCents: 50_000 })); // => ['ADD_TO_PRINCIPAL_CAPPED']
codes({ paymentOverrides: [{ period: 14, paymentCents: 50_000 }] }); // => ['UNUSED_PAYMENT_OVERRIDE']
codes({ dueDateOverrides: [{ period: 14, dueDate: '2027-03-15' }] }); // => ['UNUSED_DUE_DATE_OVERRIDE']
codes({ perTermFees: [{ period: 2, feeCents: 500, kind: 'OTHER' }] }); // => ['PER_TERM_FEE_FINANCE_CHARGE_ASSUMED']
codes({ perTermFees: [{ period: 6, feeCents: 500, kind: 'OTHER', financeCharge: true }], ...change('MODIFY', { payments: 9, firstDueDate: '2026-05-01' }) }); // => ['PER_TERM_FEES_NOT_CARRIED_AFTER_AGREEMENT']
codes({ fees: [{ id: 'F-1', effectiveDate: '2026-02-15', amountCents: 1_500 }], deposits: [pay('2026-02-16')] }); // => ['LATE_FEE_COUNTED_ON_BILL']
codes({ deposits: [pay('2025-12-20')] }); // => ['PAYMENT_BEFORE_START']
codes({ deposits: [pay('2026-03-01', 1_010_000)], interestAdjustments: [{ id: 'A-1', effectiveDate: '2026-03-02', amountCents: -50_000 }] }); // => ['INTEREST_CREDIT_EXCEEDS_BALANCE']
codes({ deposits: [pay('2026-03-01', 1_020_000)], interestAdjustments: [{ id: 'A-1', effectiveDate: '2026-04-10', amountCents: -500 }] }); // => ['POST_PAYOFF_INTEREST_CREDIT']
const handedOver = { asOf: '2026-04-20', principalCents: 700_000, paymentsLeft: 9, nextDueDate: '2026-05-01', regularPaymentCents: 88_849 };
codes({ opening: { ...handedOver, currentAnnualRatePct: 9 } }); // => ['OPENING_RATE_OVERRIDES_CONTRACT_RATE']
```

## Errors

An error is a normal JavaScript `Error` with a `message` and no code. When the shape of the input is wrong (a missing field, a wrong name, a wrong type), the message starts with the `id` of the loan. Later checks don't add it, so write the loan's id next to the message in your own log. Over many loans use `evaluateServicingPortfolio`: it gives every loan its own result or its own error with the id, and goes on (page 15).

```js
run({ termMonth: 12 }); // throws unknown field `termMonth`
run({ billingModel: 'DAILY' }); // throws unknown variant `DAILY`, expected one of
run({ principalCents: 10_000.5 }); // throws invalid type: floating point
run({ snapshotDate: '2025-12-31' }); // throws precedes
run({ firstDueDate: '2026-01-01' }); // throws must be strictly after startDate
run(change('SKIP', { dueDate: '2026-04-15' })); // throws is not a scheduled due date of this loan
```

The second one also lists all values that are allowed. The last one names the nearest due dates.

| The message says | The usual reason |
|---|---|
| `unknown field` | A typing error, or a field of another function: `deposits[].date` (page 7), `paymentsMade`, `loanAmount`. |
| `missing field` | A required field is not there, or it is `undefined`. |
| `unknown variant` | The value is written in another way: `BI_WEEKLY`, not `BIWEEKLY`. |
| `invalid type: floating point` | Dollars where cents belong, or cents that are not a whole number. Round first. |
| `invalid type: string` | A number that is sent as text, for example from a database. |
| `invalid type: null` | The value is `null`, or it is `NaN` because something went wrong before the call. |
| `Invalid startDate` (or another date) | Dates are text, `'2026-01-31'`, without a time, and the day must exist: there is no `'2026-02-30'`. |
| `precedes`, `must be strictly after`, `must be on or after` | Two dates are in the wrong order. |
| `is not a scheduled due date` | A change names a bill by its due date, and there is no bill on that day. Take the date from `bills[].dueDate`, after earlier changes. |
| `Duplicate id` | Two items in one list have the same `id`. |
| `must be 1..`, `out of range`, `exceeds` | A number is outside its limits (page 6). |
| `mutually exclusive` | Two settings that say the same thing in two ways. Give one. |
| `Refunds on deposit ... exceed` | More was given back than was paid. |

## Accepted without a word

These settings pass every check, but the model you use does not look at them, and there is no warning. Look here when a setting seems to do nothing.

| Setting | Works with |
|---|---|
| `earlyPaymentWindowDays` (loan and deposit), `partialMonths`, `creditUnusedDaysOnPayoff`, `extraPrincipalRule` | `MONTHLY_ON_BALANCE` only |
| `interestRoundingRule` | `DAILY_SIMPLE_INTEREST` only |
| `allocationStrategy: 'EQUAL_DISTRIBUTION'` | `AMORTIZED` only. The other two work like `'FIFO'`. |
| `customWaterfall` | Only with `allocationStrategy: 'CUSTOM_ORDER'`. And `'CUSTOM_ORDER'` without it works like `'FIFO'`. |
| `clearingDate` of a deposit | None. It is a note for your books. |
| `assessOnSkipped` in `lateFeeRule` | Only for the last bill. |
| `skippedPeriods` with a number no bill has | None. |
| `firstDueDate` of a `RATE` change | Not with `payment: 'KEEP'`. |

And these are not settings, but gaps in the input that the library refuses or warns on:

| Input | What happens |
|---|---|
| No `annualRatePct` and no `annualRateBps`, on the loan or on a `RATE` change | Refused. |
| A change with an `effectiveDate` after `snapshotDate` | Not applied; emits `CHANGE_AFTER_SNAPSHOT` (`effectiveDate` is the day of the agreement, not the first bill, page 3). |
| `lateFeeRule.calculation` with missing mode/amount fields | Refused. |
| Old payments, fees or changes next to `opening` | Emits `EVENT_ON_OR_BEFORE_OPENING` (page 12). |
| `skippedPeriods` with a number no bill has | Emits `SKIPPED_PERIOD_OUT_OF_RANGE` (page 12). |
| A refund, or a `returnedDate`, before the day of its payment | Refused. |
| `principalCents` of a `SET_ASIDE` or `FORGIVE` that is more than what is left | Clamped to what is left; emits `CHANGE_EXCEEDS_BALANCE`. |
| `FORGIVE` without any amount | Emits `NO_OP_CHANGE`. |
| `waivedDate` on a fee that was already paid | Emits `WAIVED_FEE_ALREADY_PAID` (page 10). |
| `rateFloorBps` above the signed rate, or `rateCapBps` below it | Clamped at the limit; emits `RATE_CLAMPED_TO_FLOOR` or `RATE_CLAMPED_TO_CAP` (page 6). |
| The same loan twice in `evaluateServicingPortfolio` | Refused per item with `status: 'ERROR'` (page 15). |
| `calculateDatedApr` with less paid back than was advanced | Refused. |

```js
run({ annualRatePct: undefined }); // throws the interest rate is missing
```

Next: [My numbers differ](./23-my-numbers-differ.md)
