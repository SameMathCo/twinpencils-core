// Paid twice a month, MONTHLY_ON_BALANCE, periods by days: a due date that is moved today must not change the bills that were paid before.
// Run:  node --test moved-due-date-and-the-paid-halves.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = c => (c < 0 ? '-$' : '$') + (Math.abs(c) / 100).toFixed(2);
const until = (loan, day) => ({ ...loan, snapshotDate: day, deposits: loan.deposits.filter(p => p.effectiveDate <= day) });
const see = (loan, day) => tp.evaluateServicingLoan(until(loan, day));
const status = (loan, day) => tp.certifyServicingLoan(until(loan, day)).status;
// $10,000.00 at 12%, 24 payments, two a month. The first four bills are paid on their due dates.
const make = more => {
  const loan = {
    id: 'L', name: 'L', startDate: '2026-06-15', principalCents: 1000000, annualRatePct: 12, termMonths: 24, paymentFrequency: 'SEMI_MONTHLY', dueDays: [1, 15],
    billingModel: 'MONTHLY_ON_BALANCE', partialMonths: 'BY_DAYS', convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO', deposits: [], ...more,
  };
  for (const { dueDate } of see(loan, loan.startDate).bills.slice(0, 4)) loan.deposits.push({ id: dueDate, effectiveDate: dueDate, amountCents: see(loan, dueDate).bills.find(b => b.dueDate === dueDate).remainingDueCents });
  return loan;
};
const paid = (loan, day) => { const { bills, summary } = see(loan, day); return [...bills.slice(0, 4).map(b => `${b.dueDate} ${usd(b.scheduledInterestCents)}`), `left ${usd(summary.remainingPrincipalCents)}`]; };
const move = (id, effectiveDate, dueDate, newDueDate) => ({ type: 'DUE_DATE', id, effectiveDate, dueDate, newDueDate });
const BEFORE = ['2026-07-01 $50.00', '2026-07-15 $48.03', '2026-08-01 $46.06', '2026-08-15 $44.07', 'left $8415.32'];

for (const convention of ['THIRTY_360', 'THIRTY_360_US', 'ACTUAL_365', 'ACTUAL_360', 'ACTUAL_ACTUAL', 'ACTUAL_ACTUAL_ICMA', 'THIRTY_ACTUAL']) test(`${convention}: September 1 is moved to September 3 on August 20, the four paid bills stay as they are`, () => {
  const loan = make({ convention });
  assert.deepEqual(paid(loan, '2026-08-20'), BEFORE);
  const moved = { ...loan, changes: [move('c', '2026-08-20', '2026-09-01', '2026-09-03')] };
  assert.deepEqual(paid(moved, '2026-08-20'), BEFORE);
  assert.equal(status(moved, '2026-08-20'), 'CERTIFIED');
});
test('the bill of September 3 has 18 days, and the certificate passes to the end of the year', () => {
  const moved = { ...make(), changes: [move('c', '2026-08-20', '2026-09-01', '2026-09-03')] };
  assert.deepEqual(see(moved, '2026-08-20').bills.slice(4, 7).map(b => b.dueDate), ['2026-09-03', '2026-09-18', '2026-10-03']);
  assert.equal(usd(see(moved, '2026-08-20').bills[4].scheduledInterestCents), '$50.49'); // 8,415.32 × 12% × 18 / 360
  for (const day of ['2026-09-03', '2026-10-20', '2026-12-31']) assert.equal(status(moved, day), 'CERTIFIED', day);
});
test('moved again a month later: the paid bills stay, and so does the bill of September 3', () => {
  const once = { ...make(), changes: [move('c', '2026-08-20', '2026-09-01', '2026-09-03')] }, twice = { ...once, changes: [...once.changes, move('d', '2026-09-21', '2026-10-03', '2026-10-07')] };
  assert.deepEqual(paid(twice, '2026-09-21'), BEFORE);
  assert.equal(usd(see(twice, '2026-09-21').bills[4].scheduledInterestCents), '$50.49');
  assert.equal(status(twice, '2026-09-21'), 'CERTIFIED');
});
for (const [dueDays, dueDate, newDueDate] of [[[10, 25], '2026-09-10', '2026-09-14'], [[15, 30], '2026-09-15', '2026-09-20'], [[5, 20], '2026-09-05', '2026-09-08']]) test(`ACTUAL_365, due on the ${dueDays[0]}th and the ${dueDays[1]}th: a moved due date leaves the paid bills alone`, () => {
  const loan = make({ dueDays, convention: 'ACTUAL_365' }), moved = { ...loan, changes: [move('c', '2026-08-31', dueDate, newDueDate)] };
  assert.deepEqual(paid(moved, '2026-08-31'), paid(loan, '2026-08-31'));
  assert.equal(status(moved, '2026-08-31'), 'CERTIFIED');
});
test('no other kind of change touches the paid bills', () => {
  const loan = make();
  for (const change of [
    { type: 'MODIFY', firstDueDate: '2026-09-15', payments: 20 }, { type: 'FREQUENCY', paymentFrequency: 'MONTHLY', firstDueDate: '2026-09-10' }, { type: 'SKIP', dueDate: '2026-09-01', interest: 'NEXT_PAYMENTS', extendTerm: true },
    { type: 'TERM', addPayments: 2, payment: 'RECALCULATE' }, { type: 'RATE', annualRatePct: 9 },
  ]) assert.deepEqual(paid({ ...loan, changes: [{ id: 'c', effectiveDate: '2026-08-20', ...change }] }, '2026-08-20'), BEFORE, change.type);
});
test('with whole periods (the default) a moved due date is right', () => {
  const { partialMonths, ...loan } = make({ partialMonths: 'WHOLE' });
  assert.deepEqual(paid({ ...loan, changes: [move('c', '2026-08-20', '2026-09-01', '2026-09-03')] }, '2026-08-20'), BEFORE);
});
