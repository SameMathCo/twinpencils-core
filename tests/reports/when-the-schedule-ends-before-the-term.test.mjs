// When the agreed payment is more than the level payment, the schedule ends before the term: the last bills are $0.00.
// If the borrower stops paying, interest keeps running after the last bill with money due, and once the snapshot reaches
// the term's last due date, projection ("Issue #15 Case 1") puts what is left on the term's last bill.
// CALCULATION_SPEC line 153 (#161): delinquencyThresholdCents "Default `0` (off). When `0 < remainingDueCents <=
// delinquencyThresholdCents` on a past-due bill, the bill stays `daysPastDue = 0` (`'PARTIAL'` or `'OPEN'`, never
// `'PAST_DUE'`)". With the tolerance off, a bill with money left after its due date is past due.
// 0.19.0 (#241) takes "interest after maturity" off the last bill before judging it. On DAILY_SIMPLE_INTEREST it counts
// that interest from the last bill with money due, so (1) after the term's last due date the whole of the term's last bill
// counts as that interest, and the bill is never late; (2) before that date, closingSnapshot takes the interest off the
// unpaid bill itself, which never received it, so a tolerance just below that bill marks it delinquencySatisfied and the
// next run starts with the loan current. MONTHLY_ON_BALANCE gives the right answer for the same loan in case 1.
// All loans made up.  Run:  node --test when-the-schedule-ends-before-the-term.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = (c) => `$${(c / 100).toFixed(2)}`;
// $1,000.00 at 12% for 12 months from January 1, 2027, ACTUAL_365, due on the 1st, agreed payment $130.00: the schedule
// is 8 x $130.00, then $5.41 on October 1, 2027 ($5.78 on MONTHLY_ON_BALANCE), then $0.00 bills to January 1, 2028.
// $130.00 is paid on each due date from February 1 to September 1, 2027, and nothing after.
const PAID = ['2027-02-01', '2027-03-01', '2027-04-01', '2027-05-01', '2027-06-01', '2027-07-01', '2027-08-01', '2027-09-01']
  .map((effectiveDate, i) => ({ id: `P${i}`, effectiveDate, amountCents: 13_000 }));
const LOAN = (billingModel, more = {}) => ({ id: 'L', name: 'L', startDate: '2027-01-01', principalCents: 100_000, annualRatePct: 12,
  termMonths: 12, billingModel, convention: 'ACTUAL_365', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP',
  paymentOverrides: Array.from({ length: 12 }, (_, i) => ({ period: i + 1, paymentCents: 13_000 })), deposits: PAID, ...more });
const FEE = { lateFeeRule: { graceDays: 10, calculation: { mode: 'FLAT_CENTS', flatCents: 1500 } } };

function termsLastBillIsLate(billingModel, snapshotDate, days) {
  const r = tp.evaluateServicingLoan(LOAN(billingModel, { snapshotDate }));
  const last = r.bills.at(-1);
  assert.equal(last.dueDate, '2028-01-01');
  assert.ok(last.remainingDueCents > 0, 'the term\'s last bill holds the interest since October 1, 2027');
  assert.equal(last.status, 'PAST_DUE',
    `bill of January 1, 2028: ${usd(last.remainingDueCents)} left, ${last.status}, ${last.daysPastDue} days past due`);
  assert.equal(last.daysPastDue, days);
  assert.equal(r.summary.totalPastDueCents, r.summary.payoffQuoteCents,
    `past due ${usd(r.summary.totalPastDueCents)}, payoff ${usd(r.summary.payoffQuoteCents)}, nothing paid since September 1, 2027`);
}

test('control: MONTHLY_ON_BALANCE, seen January 15, 2028: the term\'s last bill is past due', () => termsLastBillIsLate('MONTHLY_ON_BALANCE', '2028-01-15', 14));
for (const [snapshotDate, days] of [['2028-01-02', 1], ['2028-01-15', 14], ['2028-03-01', 60]]) {
  test(`DAILY_SIMPLE_INTEREST, seen ${snapshotDate}: the term's last bill is ${days} day${days === 1 ? '' : 's'} past due, and past due equals payoff`,
    () => termsLastBillIsLate('DAILY_SIMPLE_INTEREST', snapshotDate, days));
}

test('a $15.00 late fee after 10 days: the term\'s last bill gets one on DAILY_SIMPLE_INTEREST, as on MONTHLY_ON_BALANCE', () => {
  for (const billingModel of ['MONTHLY_ON_BALANCE', 'DAILY_SIMPLE_INTEREST']) {
    const r = tp.evaluateServicingLoan(LOAN(billingModel, { snapshotDate: '2028-01-15', ...FEE }));
    const fee = r.lateFees.find((f) => f.dueDate === '2028-01-01');
    assert.equal(fee?.expectedFeeCents, 1500, `${billingModel}: late fee rows ${JSON.stringify(r.lateFees.map((f) => [f.dueDate, f.expectedFeeCents]))}`);
  }
});

// A tolerance just below what is left on the October 1 bill ($5.41 on DAILY_SIMPLE_INTEREST, $5.78 on MONTHLY_ON_BALANCE).
// A hand-over between that bill and the term's last due date must keep the bill past due, and the next run must agree
// with one run to the same day.
for (const [billingModel, tolerance, handover] of [['DAILY_SIMPLE_INTEREST', 530, '2027-12-15'], ['DAILY_SIMPLE_INTEREST', 540, '2027-11-15'],
  ['DAILY_SIMPLE_INTEREST', 540, '2027-12-15'], ['MONTHLY_ON_BALANCE', 577, '2027-12-15']]) {
  test(`${billingModel}, ${usd(tolerance)} tolerance, hand-over on ${handover}: the October 1 bill stays past due`, () => {
    const more = { delinquencyThresholdCents: tolerance };
    const h = tp.evaluateServicingLoan(LOAN(billingModel, { ...more, snapshotDate: handover }));
    const oct = h.bills.find((b) => b.dueDate === '2027-10-01');
    const handed = h.closingSnapshot.unpaidBills.find((u) => u.dueDate === '2027-10-01');
    assert.equal(oct.status, 'PAST_DUE');
    assert.notEqual(handed.delinquencySatisfied, true,
      `the report says ${oct.status}, ${oct.daysPastDue} days, ${usd(oct.remainingDueCents)} left; closingSnapshot says delinquencySatisfied: true`);
    const after = tp.evaluateServicingLoan({ ...LOAN(billingModel, more), startDate: handover, firstDueDate: undefined,
      snapshotDate: '2028-03-01', opening: h.closingSnapshot, deposits: [] });
    const straight = tp.evaluateServicingLoan(LOAN(billingModel, { ...more, snapshotDate: '2028-03-01' }));
    assert.equal(straight.highlights.daysPastDue, 152);
    assert.equal(after.highlights.daysPastDue, straight.highlights.daysPastDue,
      `March 1, 2028: ${after.highlights.daysPastDue} days past due and ${usd(after.summary.totalPastDueCents)} past due after the hand-over, ${straight.highlights.daysPastDue} days and ${usd(straight.summary.totalPastDueCents)} in one run`);
  });
}
