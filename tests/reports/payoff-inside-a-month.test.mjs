// MONTHLY_ON_BALANCE: a payoff in the middle of a month, on a loan where nothing else happens.
// A whole month costs one month's interest. A day outside a whole month costs 1/30 of a month or 1/365 of the year (docs/STANDARDS.md, M-2):
//   Illinois, 38 Ill. Adm. Code 110.80(c): "one month's interest for each calendar month and 1/30th of a month's interest for each day in a fraction of a month
//   or, alternatively, 1/365th of the agreed annual rate for each day actually elapsed"
// Run:  node --test payoff-inside-a-month.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = c => '$' + (c / 100).toFixed(2);
// $10,000.00 at 12% from January 10, 2026, due on the 10th, nothing paid: one month's interest is $100.00.
const LOAN = {
  id: 'L', name: 'L', startDate: '2026-01-10', firstDueDate: '2026-02-10', principalCents: 1000000, annualRatePct: 12, termMonths: 12, billingModel: 'MONTHLY_ON_BALANCE',
  roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO', deposits: [],
};
const owed = (convention, day, more) => usd(tp.evaluateServicingLoan({ ...LOAN, convention, snapshotDate: day, ...more }).summary.accruedInterestToSnapshotCents);
const DAYS = ['2026-01-20', '2026-02-10', '2026-02-20', '2026-03-09', '2026-03-10', '2026-04-09']; // 10 days | a month | + 10 days | + 27 days | two months | + 30 days

test('ACTUAL_360: a day costs 1/30 of a month, $3.33', () => {
  assert.deepEqual(DAYS.map(d => owed('ACTUAL_360', d)), ['$33.33', '$100.00', '$133.33', '$190.00', '$200.00', '$300.00']);
});
test('ACTUAL_365: a day costs 1/365 of the year, $3.29', () => {
  assert.deepEqual(DAYS.map(d => owed('ACTUAL_365', d)), ['$32.88', '$100.00', '$132.88', '$188.77', '$200.00', '$298.63']);
});
test('ACTUAL_ACTUAL: in 2026 the same', () => {
  assert.deepEqual(DAYS.map(d => owed('ACTUAL_ACTUAL', d)), ['$32.88', '$100.00', '$132.88', '$188.77', '$200.00', '$298.63']);
});
test('the certificate goes with these amounts', () => {
  for (const convention of ['ACTUAL_360', 'ACTUAL_365', 'ACTUAL_ACTUAL']) for (const day of DAYS) assert.equal(tp.certifyServicingLoan({ ...LOAN, convention, snapshotDate: day }).status, 'CERTIFIED', `${convention} ${day}`);
});
test('keep: ACTUAL_ACTUAL_ICMA is the day count for a share of the month: 10 of 31 and 10 of 28 days', () => {
  assert.deepEqual(DAYS.map(d => owed('ACTUAL_ACTUAL_ICMA', d)), ['$32.26', '$100.00', '$135.71', '$196.43', '$200.00', '$296.77']);
});
test('keep: THIRTY_360', () => {
  assert.deepEqual(DAYS.map(d => owed('THIRTY_360', d)), ['$33.33', '$100.00', '$133.33', '$196.67', '$200.00', '$296.67']);
});
test('keep: number 3 of #211: $1.00 extra inside a month still saves $1.01 on the next due date', () => {
  const extra = { partialMonths: 'BY_DAYS', deposits: [{ id: 'x', effectiveDate: '2026-02-20', amountCents: 100, applyTo: ['PRINCIPAL'] }] };
  for (const convention of ['ACTUAL_360', 'ACTUAL_365', 'ACTUAL_ACTUAL', 'ACTUAL_ACTUAL_ICMA']) {
    const pay = l => tp.evaluateServicingLoan({ ...LOAN, convention, snapshotDate: '2026-03-10', ...l }).summary.payoffQuoteCents;
    assert.equal(pay({ partialMonths: 'BY_DAYS' }) - pay(extra), 101, convention); // $1.00 and 18 of 28 days of 1% of it, $0.0064, rounded
  }
});
