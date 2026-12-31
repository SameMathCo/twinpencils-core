# 18. The fee ledger: is every fee allowed, and was it put right?

`replayFeeLedger` takes the fee rules of an agreement and the list of what happened, and stops at the first fee that breaks a rule. When a fee was given back later, it also works out the interest the fee has caused.

| You want to | Use |
|---|---|
| Know if a fee was allowed: too early, too high, too often, not in the agreement | This page |
| Know if a refunded late fee also gave back the interest it caused | This page |
| Run a real loan with its bills, days late and payoff, with fees in it | `fees` and `lateFeeRule` on page 10 |

The fee ledger is a check of fees, not a second loan calculation. It always has monthly bills on the 1st, one twelfth of the yearly rate per month, and a payment it works out itself. Paying late in the month costs no extra interest here. So use its interest numbers only for the question "what did this fee change?".

```js
import { init, replayFeeLedger, compareFeeLedger, mergeFeeRules, BUILT_IN_FEE_CATALOG } from '@samemathco/twinpencils-core';
await init();

const contract = {
  startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12,
  waterfall: 'INTEREST_FEES_PRINCIPAL', feeRules: BUILT_IN_FEE_CATALOG,
};
const replay = (events, more = {}) => replayFeeLedger({
  version: 'fee-ledger.v1', loanId: 'EX-18', asOf: '2026-03-31', contract: { ...contract, ...more },
  events: events.map((e, i) => ({ ...e, sequence: i + 1 })),
});
const pay = (id, effectiveDate, period, amountCents = 88_849) => ({ id, effectiveDate, period, type: 'payment', amountCents });
const lateFee = (id, effectiveDate, period, amountCents = 2_500) => ({ id, effectiveDate, period, type: 'fee_assess', feeCode: 'LATE_FEE', amountCents });
```

## Was the late fee allowed?

The first bill is due on February 1. The built-in rule gives 10 days, so the first day for a fee is February 12.

```js
const early = replay([lateFee('F-1', '2026-02-11', 1), pay('P-1', '2026-02-14', 1)]);
[early.status, early.code, early.eventId]; // => ['RULE_VIOLATION', 'GRACE_PERIOD_ACTIVE', 'F-1']
early.message; // => 'Late payment fee assessed 10 days past 2026-02-01; contract requires a 10-day grace period (fee permitted after day 10).'
const fine = replay([lateFee('F-1', '2026-02-12', 1), pay('P-1', '2026-02-14', 1)]);
[fine.status, fine.totals.paidFeesCents, fine.totals.endingPrincipalCents]; // => ['CALCULATED', 2_500, 923_651]
```

The payment of $888.49 paid $100.00 interest, then the $25.00 fee, then principal. Without the fee the principal would be $25.00 lower.

**A late fee must not make the next bill late.** Here the first payment comes on February 14, the fee is charged on the 15th, and the second payment comes on time and in full. The fee takes $25.00 of it, so the bill looks $25.00 short. A second late fee for that is refused:

```js
const chain = [pay('P-1', '2026-02-14', 1), lateFee('F-1', '2026-02-15', 1), pay('P-2', '2026-03-01', 2), lateFee('F-2', '2026-03-12', 2)];
[replay(chain).code, replay(chain).eventId]; // => ['FEE_PYRAMIDING', 'F-2']
replay(chain, { waterfall: 'INTEREST_PRINCIPAL_FEES' }).code; // => 'GRACE_PERIOD_ACTIVE'
```

When fees are paid last, the bill was simply paid on time, and the answer is `GRACE_PERIOD_ACTIVE`: no late fee is due at all.

<!-- options: FeeLedgerInput -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `version` | Always `'fee-ledger.v1'`. | Always. | Required |
| `loanId` | Your number of the loan. It only comes back in the result. | Always. | Required |
| `asOf` | The day of the check. Interest runs up to the last due date on or before it. No event may be later. | Always. | Required |
| `contract` | The loan and its fee rules. | Always. | Required |
| `events` | What happened, in order. | Always. An empty list is fine. | Required |

<!-- options: FeeLedgerContract -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `startDate` | The first day of the loan. It must be the 1st of a month. The first bill is due one month later. | Always. For a loan that starts on another day take the 1st from which its first bill is one month away. | Required |
| `principalCents` | The amount, $100 to $1,000,000. | Always. | Required |
| `annualRatePct`, `annualRateBps` | The rate, up to 36%. | Give one. | 0% |
| `termMonths` | Number of payments, 1 to 60. | Always. | Required |
| `waterfall` | What a payment pays first. | Always. Take it from the agreement. | Required |
| `feeRules` | The fees the agreement knows. A fee with a code that is not in this list is refused. | Always. Start with `BUILT_IN_FEE_CATALOG` or `mergeFeeRules([...])`. | Required |

<!-- values: WaterfallOrder -->
| Value | What it does | Use it when |
|---|---|---|
| `INTEREST_FEES_PRINCIPAL` | Interest, then fees, then principal. | The agreement pays fees before principal. |
| `FEES_INTEREST_PRINCIPAL` | Fees first. | The agreement says so. It is the hardest order for the customer. |
| `INTEREST_PRINCIPAL_FEES` | Interest and the planned principal of the bill, then fees, and what is left goes to principal. | A late fee must not touch the regular payment. |

## The events

<!-- options: FeeLedgerEvent/* -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `id` | Your number for the event. Each one only once. | Always. | Required |
| `sequence` | 1, 2, 3 and so on, without a gap. | Always. | Required |
| `effectiveDate` | The day it counts. Dates may not go back. | Always. | Required |
| `period` | The number of the bill it belongs to: 1 is the first bill. A payment that comes late for bill 1 still has `period: 1`. Dates earlier than the start of `period` are refused. | Always. | Required |

<!-- options: FeeLedgerEvent/payment -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `type` | `'payment'`: money from the customer. | Always. | Required |
| `amountCents` | The amount. | Always. | Required |
| `channel` | How it was paid. A note: the channel that counts for a fee is the one at the fee. | You want to keep it. | None |

<!-- options: FeeLedgerEvent/fee_assess -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `type` | `'fee_assess'`: a fee is charged. All rules are checked here. | Always. | Required |
| `feeCode` | Which fee: the `code` of a rule. | Always. | Required |
| `amountCents` | The amount. It may be lower than the rule allows, not higher. | Always. | Required |
| `channel` | How the customer paid. A rule can forbid its fee for some channels. | Fees for a way to pay. | Not checked |
| `reason` | A note. | You want to keep it. | None |

<!-- options: FeeLedgerEvent/fee_waive -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `type` | `'fee_waive'`: a fee, or a part of it, that is still unpaid is dropped. | The fee was not paid yet. For money already paid use a refund. | Required |
| `feeId` | The `id` of the event that charged the fee. | Always. | Required |
| `amountCents` | How much is dropped. | Always. | Required |
| `reason` | A note. | You want to keep it. | None |

<!-- options: FeeLedgerEvent/fee_refund -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `type` | `'fee_refund'`: a fee that was paid is given back. | The fee was paid, or was added to the principal. | Required |
| `feeId` | The `id` of the event that charged the fee. | Always. | Required |
| `amountCents` | How much is given back. | Always. | Required |
| `mode` | Where the money goes. | Always. | Required |
| `reason` | A note. | You want to keep it. | None |

<!-- values: FeeRefundMode -->
| Value | What it does | Use it when |
|---|---|---|
| `CASH_REFUND` | The customer gets the money. The principal stays. | You sent a check or a transfer. |
| `CREDIT_TO_PRINCIPAL` | The principal goes down on the day of the refund. | You credited the loan. |
| `BACKDATED_REVERSAL` | The same numbers as `CREDIT_TO_PRINCIPAL`; the word stays in the result. The interest is not corrected by itself: add an `interest_adjust`. | Your system took the fee back as of the day it was charged. |

<!-- options: FeeLedgerEvent/interest_adjust -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `type` | `'interest_adjust'`: interest is corrected. The principal moves by the amount. | A refund must also give back interest. | Required |
| `amountCents` | Minus gives interest back, plus charges it. Not 0. | Always. | Required |
| `referenceFeeId` | The fee that was the reason. | The correction belongs to a refunded fee. | None |
| `reason` | Why. | Always. | Required |

<!-- values: InterestAdjustReason -->
| Value | What it does | Use it when |
|---|---|---|
| `FEE_REVERSAL_RETRO_INTEREST` | Marks the correction as part of a fee refund. The replay without the fee leaves it out. | You give back the interest of a refunded fee. |
| `RATE_CORRECTION` | A note. The correction also stays in the replay without the fee. | The rate was wrong. |
| `GOODWILL_CREDIT` | A note. The correction also stays in the replay without the fee. | You give the customer something without having to. |
| `ACCRUAL_CORRECTION` | A note. The correction also stays in the replay without the fee. | The interest had been worked out wrongly. |

## A refunded fee leaves interest behind

The fee of $25.00 was taken out of the first payment, so $25.00 of principal was not paid in February. It cost interest in the next month. Giving back only the $25.00 leaves that interest with the customer.

```js
const paid = [lateFee('F-1', '2026-02-12', 1), pay('P-1', '2026-02-14', 1), pay('P-2', '2026-03-01', 2)];
const refund = { id: 'R-1', effectiveDate: '2026-03-10', period: 2, type: 'fee_refund', feeId: 'F-1', amountCents: 2_500, mode: 'CREDIT_TO_PRINCIPAL' };
const half = replay([...paid, refund]);
[half.retroactiveAudit.phantomInterestCents, half.retroactiveAudit.fullyRemediated]; // => [25, false]
compareFeeLedger(half).headline; // => 'Fee refunded, but +$0.25 phantom interest remains unremediated'
```

The audit replays the same loan without the fee and compares. Give back what it asks for, and the loan is where it would have been:

```js
const interestBack = { id: 'I-1', effectiveDate: '2026-03-10', period: 2, type: 'interest_adjust', amountCents: half.retroactiveAudit.requiredInterestAdjustmentCents, referenceFeeId: 'F-1', reason: 'FEE_REVERSAL_RETRO_INTEREST' };
const whole = replay([...paid, refund, interestBack]);
[whole.retroactiveAudit.fullyRemediated, whole.retroactiveAudit.endingBalanceDriftCents, compareFeeLedger(whole).status]; // => [true, 0, 'CLEAN_MATCH']
```

With a refund in cash, `compareFeeLedger` accounts for the cash returned to the customer (`CLEAN_MATCH` once the retroactive interest adjustment is posted). In `retroactiveAudit` itself, `endingBalanceDriftCents` excludes the refunded cash so `fullyRemediated` is `true` once interest is adjusted:

```js
const inCash = replay([...paid, { ...refund, mode: 'CASH_REFUND' }, interestBack]).retroactiveAudit;
[inCash.unremediatedInterestDeltaCents, inCash.endingBalanceDriftCents, inCash.fullyRemediated]; // => [0, 0, true]
```

<!-- report: RetroactiveInterestAudit -->
| Field | What it is and when to use it |
|---|---|
| `triggered` | `true` when a paid fee was given back, or a fee that had been added to the principal was dropped in a later month. Otherwise the audit shows the loan as it is. |
| `reversedFeeIds` | The fees that were taken back. |
| `actualInterestBeforeAdjustCents` | The interest as it was charged, before corrections. |
| `counterfactualInterestCents` | The interest of the same loan without the fee. |
| `phantomInterestCents` | The interest the fee has caused: as charged, minus without the fee. |
| `requiredInterestAdjustmentCents` | The correction that makes it right. Minus means the customer gets it. |
| `postedInterestAdjustmentCents` | The corrections in your list. |
| `unremediatedInterestDeltaCents` | What is still missing. 0 is good, plus means the customer still pays for the fee. |
| `actualEndingPrincipalCents`, `counterfactualEndingPrincipalCents` | The principal as it is, and without the fee. |
| `endingBalanceDriftCents` | How much more the customer owes than without the fee, open interest included. |
| `fullyRemediated` | `true` when both `unremediatedInterestDeltaCents` and `endingBalanceDriftCents` (adjusted for cash refunds) are 0. |

## The fee rules

`BUILT_IN_FEE_CATALOG` has 11 usual rules. They are examples of careful rules, not the rules of your agreement.

| Code | Rule |
|---|---|
| `LATE_FEE` | 5% of the payment, at least $15, at most $25, after 10 days, once per bill, never because of an older fee |
| `NSF_FEE` | $25 for a returned payment, once per bill |
| `ORIGINATION_FEE` | 2% of the principal, at most $500, once, added to the principal |
| `SERVICING_FEE` | $5, once per bill |
| `PAPER_STATEMENT_FEE` | $2, once per bill |
| `MODIFICATION_FEE` | $100, twice in the life of the loan, added to the principal |
| `DEFERRAL_FEE` | $35, once per bill |
| `COLLECTION_FEE` | 10% of the principal, at most $250, added to the principal |
| `ACH_FEE`, `PREPAYMENT_FEE`, `PAYOFF_QUOTE_FEE` | Not allowed |

`mergeFeeRules` returns the catalog with your rules in it. A rule with a known `code` replaces the whole built-in rule, so write down everything it needs.

```js
const ours = mergeFeeRules([{
  code: 'LATE_FEE', label: 'Late fee', category: 'DELINQUENCY', policy: 'PERMIT',
  calculation: { mode: 'FLAT_CENTS', flatCents: 2_900 }, graceDays: 15, maxOccurrencesPerPeriod: 1, antiPyramiding: true,
  capitalizesToPrincipal: false, accruesInterest: false,
}]);
replay([lateFee('F-1', '2026-02-16', 1, 2_900)], { feeRules: ours }).code; // => 'GRACE_PERIOD_ACTIVE'
replay([lateFee('F-1', '2026-02-17', 1, 2_900)], { feeRules: ours }).status; // => 'CALCULATED'
replay([lateFee('F-1', '2026-02-17', 1, 3_000)], { feeRules: ours }).expectedCapCents; // => 2_900
```

<!-- options: FeeRuleDefinition -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `code` | The name events use: capitals, digits and `_`, 2 to 48 characters, also `CUSTOM:NAME`. | Always. | Required |
| `label` | The name in messages. | Always. | Required |
| `category` | A group for your reports. It changes no number. | Always. | Required |
| `policy` | `'PERMIT'`: allowed within the rule. `'PROHIBIT'`: every such fee is refused. | Always. Write forbidden fees down too, the message is then clear. | Required |
| `calculation` | The highest amount. | Always, also for a forbidden fee. | Required |
| `graceDays` | Days after the due date in which no fee is allowed (0 to 60). It also refuses a fee when the bill was paid in full by then. | Late fees. | No such check |
| `maxOccurrencesPerPeriod` | How often per bill. | "One late fee per payment." | No limit |
| `maxOccurrencesLifetime` | How often in the life of the loan. | Fees that are charged once. | No limit |
| `antiPyramiding` | Refuses the fee when the payment came in full and only an older fee made it short. | Late fees. For US consumer loans leave it on. | Off |
| `exemptChannels` | Ways to pay for which this fee is never allowed. | "No fee for AutoPay." | None |
| `capitalizesToPrincipal` | `true`: the fee is added to the principal. `false`: it stays next to it, unpaid, until a payment covers it. | Always. Take it from the agreement. | Required |
| `accruesInterest` | For a fee that stays next to the principal: `true` means it bears interest while it is unpaid. A fee added to the principal bears interest anyway. | Always. | Required |
| `description` | A note. | You want to keep the words of the agreement. | None |

<!-- options: FeeCalculationRule -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `mode` | How the highest amount is worked out. | Always. | Required |
| `flatCents` | The amount for `FLAT_CENTS`. | With that mode. | 0, so every fee is too high |
| `rateBps` | The percentage: 500 is 5%. | With the two percent modes. | 0 |
| `minCents`, `maxCents` | The amount is never below or above this. | "5%, at least $15, at most $25." | No limit |
| `tiers` | Steps by the balance. | With `TIERED_BY_BALANCE`. | None, so 0 |

<!-- values: FeeCalculationMode -->
| Value | What it does | Use it when |
|---|---|---|
| `FLAT_CENTS` | A fixed amount. | "$29 per late payment." |
| `PERCENT_OF_INSTALLMENT` | A part of the regular payment. | "5% of the payment." |
| `PERCENT_OF_PRINCIPAL` | A part of the principal on the day of the fee. | "2% of the amount." |
| `TIERED_BY_BALANCE` | An amount by the principal on the day of the fee. | "$10 up to $5,000, above that $20." |

<!-- options: FeeTier -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `upToBalanceCents` | The step goes up to this balance. `null` is the last step, without an end. | Always, rising from step to step. | Required |
| `feeCents` | The amount of the step. | Always. | Required |

<!-- values: FeeCategory -->
| Value | What it does | Use it when |
|---|---|---|
| `DELINQUENCY` | Groups late fees. It changes no number. | The customer pays late. |
| `PAYMENT_CHANNEL` | Groups fees for a way to pay. It changes no number. | Paying by card or by phone costs extra. |
| `RETURNED_PAYMENT` | Groups fees for returned payments. It changes no number. | The bank sends a payment back. |
| `ORIGINATION` | Groups fees at the start of the loan. It changes no number. | The loan is made. |
| `SERVICING` | Groups running fees. It changes no number. | Paper statements, copies, yearly fees. |
| `MODIFICATION` | Groups fees for changes. It changes no number. | A deferral or a new agreement. |
| `PAYOFF` | Groups fees at the end of the loan. It changes no number. | Paying off early, payoff letters. |
| `DEFAULT` | Groups the costs of collecting. It changes no number. | The loan is in default. |
| `CUSTOM` | Your own group. It changes no number. | Nothing else fits. |

<!-- values: PaymentChannel -->
| Value | What it does | Use it when |
|---|---|---|
| `ACH_AUTOPAY` | An automatic bank payment. A fee rule can make it free in `exemptChannels`. | The customer has automatic payments. |
| `ACH_ONE_TIME` | A single bank payment. A fee rule can make it free in `exemptChannels`. | The customer pays once from a bank account. |
| `DEBIT_CARD` | A card payment. A fee rule can make it free in `exemptChannels`. | The customer pays by card. |
| `PHONE_AGENT` | A payment that a person takes on the phone. A fee rule can make it free in `exemptChannels`. | The customer calls to pay. |
| `CHECK` | A check. A fee rule can make it free in `exemptChannels`. | The customer sends a check. |
| `WIRE` | A wire. A fee rule can make it free in `exemptChannels`. | The customer sends a wire. |
| `PORTAL_FREE` | A payment on your website that is always meant to be free. List it in `exemptChannels`. | The customer pays online without a fee. |

## The result

First look at `status`. On the first broken rule the replay stops, so later events were not looked at: fix or remove the event and run it again.

<!-- report: FeeLedgerResult/* -->
| Field | What it is and when to use it |
|---|---|
| `version` | `'fee-ledger.v1'`. |
| `status` | `'CALCULATED'`, or the kind of failure. |

When something is wrong, the rest of the result is:

<!-- report: FeeLedgerResult/other -->
| Field | What it is and when to use it |
|---|---|
| `code` | What is wrong. Use this in your code. |
| `message` | What is wrong, in words for a person. |
| `at`, `eventId` | The `sequence` and the `id` of the event. `at` is 0 when the contract or the date is wrong. |
| `feeCode` | The rule, when the failure is about a fee. |
| `expectedCapCents`, `attemptedCents` | The highest amount allowed, and the amount in the event. |

<!-- values: FeeFailureStatus -->
| Value | What it does | Use it when |
|---|---|---|
| `INVALID_INPUT` | The input can't be right: dates, numbers, ids. | Fix the data. |
| `RULE_VIOLATION` | The input is fine, the fee is not allowed. | This is a finding about the fee. |
| `UNSUPPORTED` | The version or the fee code is not known. | Add the rule, or fix the code. |

<!-- values: FeeFailureCode -->
| Value | What it does | Use it when |
|---|---|---|
| `LOG_VERSION` | `version` is not `'fee-ledger.v1'`. | Fix the input. |
| `CONTRACT` | The loan is outside the limits, or an amount is not a positive whole number of cents. | Fix the input. |
| `CUSTOM_RULE` | A fee rule is not valid. The message says why. | Fix the rule. |
| `EVENT_ORDER` | `sequence` has a gap or starts elsewhere. | Number the events again. |
| `EVENT_DATE` | A date goes back, or is after `asOf`. | Sort the events, or choose a later `asOf`. |
| `DUPLICATE_ID` | Two events have the same `id`. | Fix the ids. |
| `UNKNOWN_FEE_CODE` | No rule has this code. | The agreement does not know the fee, or your list is not complete. |
| `UNKNOWN_FEE_REF` | `feeId` does not name a fee that was charged before. | Fix the reference. |
| `FEE_PROHIBITED` | The rule says `PROHIBIT`. | The fee must go. |
| `EXEMPT_CHANNEL_FEE` | The fee is not allowed for this way to pay. | The fee must go. |
| `GRACE_PERIOD_ACTIVE` | The fee came within the grace days, or the bill was paid in full in time. | The fee must go. |
| `PERIOD_LIMIT_EXCEEDED` | More fees for one bill than allowed. | The second one must go. |
| `LIFETIME_LIMIT_EXCEEDED` | More fees than allowed in the life of the loan. | The last one must go. |
| `FEE_PYRAMIDING` | The bill was only short because an older fee was taken out of the payment. | The fee must go. |
| `FEE_EXCEEDS_CAP` | Higher than the rule allows. | Compare `attemptedCents` with `expectedCapCents`. |
| `WAIVER_EXCEEDS_UNPAID` | More is dropped than is unpaid. | Use `fee_refund` for money already paid. |
| `REFUND_EXCEEDS_PAID` | More is given back than was paid. | Use `fee_waive` for money not paid yet. |
| `NEGATIVE_BALANCE` | A credit is larger than the principal. | Pay the rest out in cash. |

When it was `'CALCULATED'`, the rest is:

<!-- report: FeeLedgerResult/CALCULATED -->
| Field | What it is and when to use it |
|---|---|
| `loanId`, `asOf`, `waterfall` | From your input. |
| `regularPaymentCents` | The monthly payment the library worked out. |
| `steps` | One line per event. |
| `fees` | One line per fee, with what became of it. |
| `totals` | The sums. `netInterestCents` is the interest with the corrections, `unappliedCashCents` is money above the whole debt. |
| `retroactiveAudit` | The comparison with the loan without the refunded fees. |

<!-- report: FeeLedgerStep -->
| Field | What it is and when to use it |
|---|---|
| `sequence`, `eventId`, `effectiveDate`, `period`, `type` | The event. |
| `summary` | The step in words. |
| `openingPrincipalCents`, `closingPrincipalCents` | The principal before and after. |
| `accruedInterestCents` | Interest added by this payment: the months up to its bill that had not been counted yet. |
| `allocatedInterestCents`, `allocatedFeesCents`, `allocatedPrincipalCents` | Where the money went. For a refund or an interest correction in favor of the customer: what the principal went down by. |
| `feeDeltaCents` | How the fees changed: plus when charged, minus when paid, dropped or given back. |
| `interestAdjustCents` | The amount of an `interest_adjust`. |
| `closingUnpaidFeesCents` | Fees still open after the event. |
| `siphonedPrincipalCents` | Principal of this payment that went to fees instead. This is what causes the extra interest. |

<!-- report: FeeInstance -->
| Field | What it is and when to use it |
|---|---|
| `feeId`, `feeCode`, `label`, `category`, `period`, `assessedDate` | The fee and its rule. |
| `assessedCents`, `expectedCapCents` | The amount charged and the highest amount allowed. |
| `capitalizesToPrincipal`, `accruesInterest` | From the rule. |
| `paidCents`, `waivedCents`, `refundedCents`, `remainingUnpaidCents` | What became of it. |
| `reversedDate`, `refundMode` | When and how it was given back, or `null`. |

## Compare with a statement

`compareFeeLedger` says in one word if all is right. With the numbers of another system it also shows where they differ.

```js
const plain = replay(paid);
const statement = { source: 'Servicer A', reportedEndingPrincipalCents: 844_139, reportedTotalInterestCents: 19_237, reportedNetFeesCents: 2_500, reportedInterestAdjustCents: 0 };
compareFeeLedger(plain).status; // => 'CLEAN_MATCH'
const verdict = compareFeeLedger(plain, statement);
[verdict.status, verdict.endingPrincipalDeltaCents, verdict.interestDeltaCents, verdict.netFeesDeltaCents]; // => ['SERVICER_DISCREPANCY', 100, 0, 0]
```

<!-- arguments: compareFeeLedger -->
| Argument | What it does | Use it when |
|---|---|---|
| `result` | The result of `replayFeeLedger`. | Always. |
| `statement` | The numbers of the other system. | You have them. Without it only the replay is judged. |

<!-- options: ServicerFeeStatement -->
| Option | What it does | Use it when | If you leave it out |
|---|---|---|---|
| `source` | The name of the other system, for the messages. | Always. | Required |
| `reportedEndingPrincipalCents` | The principal in the other system on `asOf`. | Always. | Required |
| `reportedTotalInterestCents` | All interest in the other system so far, corrections included. | Always. | Required |
| `reportedNetFeesCents` | Fees charged minus those dropped and given back. | Always. | Required |
| `reportedInterestAdjustCents` | The interest corrections in the other system. Compared against the replay (a mismatch returns `SERVICER_DISCREPANCY`). | Always. | Required |

<!-- report: FeeComparisonVerdict -->
| Field | What it is and when to use it |
|---|---|
| `status` | `'CLEAN_MATCH'`: all right. `'SERVICER_DISCREPANCY'`: the statement differs. `'RETRO_INTEREST_UNREMEDIATED'`: a fee was given back, but the loan is not where it would be without the fee. `'POLICY_BLOCKED'`: a rule was broken, or the input is wrong; there are no numbers. |
| `headline` | The verdict in a line. |
| `findings` | Every difference in a sentence. |
| `endingPrincipalDeltaCents`, `interestDeltaCents`, `netFeesDeltaCents` | Statement minus library. After a refunded fee the library's side is the loan without the fee. |
| `unremediatedInterestDeltaCents` | From the audit: interest the customer has still paid for a refunded fee. |

Next: [Mortgages](./19-mortgages.md)
