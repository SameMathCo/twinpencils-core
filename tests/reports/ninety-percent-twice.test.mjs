// Rule L-1 (delinquencyThresholdPctBps, the 90% rule) when two payments in a row are each 90% of the payment.
// Uniform Retail Credit Classification and Account Management Policy, 65 FR 36903 (June 12, 2000):
//   "A payment equivalent to 90 percent or more of the contractual payment may be considered a full payment in computing
//    past due status. Alternatively, the institution may aggregate payments and give credit for any partial payment
//    received." ... "An institution may use either or both methods in its portfolio, but may not use both methods
//    simultaneously with a single loan."
// docs/STANDARDS.md, L-1: "a lender MAY count 90% of a payment as a full one, or add up partial payments. Not both on one loan."
// 0.17.0 adds the payments up first: the March payment first fills the $8.88 the February payment left on bill 1, so bill 2
// keeps only $71.07 of it, is $17.76 short (20%), and counts as 19 days past due. Two payments of 90% are two full
// payments under the rule, so nothing is past due. The $17.76 is still owed: the rule changes the status, not the money.
// Run:  node --test ninety-percent-twice.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

// $1,000.00 at 12% for 12 months from January 1, 2027, due on the 1st: the payment is $88.83.
// 90% of it is $79.947, so $79.95 is a full payment under the rule and $79.94 is not (the tolerance is floor(8,883 x 10%) = 888 cents).
const LOAN = { id: 'L', name: 'L', startDate: '2027-01-01', firstDueDate: '2027-02-01', principalCents: 100000, annualRatePct: 12, termMonths: 12,
  billingModel: 'DAILY_SIMPLE_INTEREST', convention: 'ACTUAL_365', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO' };
const RULE = { delinquencyThresholdPctBps: 9000 };
const paid = (amounts, day, more = RULE) => tp.evaluateServicingLoan({ ...LOAN, ...more, snapshotDate: day,
  deposits: amounts.map((amountCents, i) => ({ id: `d${i}`, effectiveDate: ['2027-02-01', '2027-03-01'][i], amountCents })) });

test('$79.95 on February 1 and $79.95 on March 1: nothing is past due on March 20', () => {
  const r = paid([7995, 7995], '2027-03-20');
  assert.equal(r.highlights.daysPastDue, 0);
  assert.equal(r.summary.totalPastDueCents, 0);
  assert.deepEqual(r.bills.slice(0, 2).map(b => b.daysPastDue), [0, 0]);
});

test('the money is still owed: bill 2 asks $17.76 more and the payoff is the same as without the rule', () => {
  const r = paid([7995, 7995], '2027-03-20');
  assert.equal(r.bills[1].remainingDueCents, 1776);
  assert.equal(r.summary.payoffQuoteCents, paid([7995, 7995], '2027-03-20', {}).summary.payoffQuoteCents);
});

test('on April 20, with nothing paid in April, only the April bill is past due: 19 days, $88.83', () => {
  const r = paid([7995, 7995], '2027-04-20');
  assert.equal(r.highlights.daysPastDue, 19);
  assert.equal(r.summary.totalPastDueCents, 8883);
});

// A late fee of $15.00 after 10 days, charged to the loan. 0.17.0 already charges none for one payment of $79.95, so two in a
// row should cost none either.
const FEE = { ...RULE, lateFeeRule: { graceDays: 10, calculation: { mode: 'FLAT_CENTS', flatCents: 1500 }, applyToLoan: true } };

test('no late fee for March either: the payoff is what it is without a late fee rule', () => {
  const r = paid([7995, 7995], '2027-03-20', FEE);
  assert.equal(JSON.stringify(r.lateFees.map(f => [f.billNo, f.expectedFeeCents])), '[]'); // 0.17.0: [[2,1500]], $15.00 for bill 2
  assert.equal(r.summary.payoffQuoteCents, paid([7995, 7995], '2027-03-20').summary.payoffQuoteCents); // 0.17.0: $15.00 more
});

test('keep: a late fee for one payment of $79.94, none for one of $79.95', () => {
  assert.deepEqual(paid([7994], '2027-02-20', FEE).lateFees.map(f => [f.billNo, f.expectedFeeCents, f.status]), [[1, 1500, 'MATCHES']]);
  assert.deepEqual(paid([7995], '2027-02-20', FEE).lateFees, []);
});

test('keep: one payment of $79.95 is a full payment, one of $79.94 is 19 days past due on February 20', () => {
  assert.equal(paid([7995], '2027-02-20').highlights.daysPastDue, 0);
  assert.equal(paid([7994], '2027-02-20').highlights.daysPastDue, 19);
});

test('keep: two payments of $79.94 are not full payments: 19 days past due on March 20', () => {
  assert.equal(paid([7994, 7994], '2027-03-20').highlights.daysPastDue, 19);
});

test('keep: $44.42 then $119.92 (50%, then 135%) is one full payment, for February: March is 19 days past due', () => {
  assert.equal(paid([4442, 11992], '2027-03-20').highlights.daysPastDue, 19);
});

test('keep: without the rule, two payments of $79.95 leave March 19 days past due (partial payments added up)', () => {
  assert.equal(paid([7995, 7995], '2027-03-20', {}).highlights.daysPastDue, 19);
});
