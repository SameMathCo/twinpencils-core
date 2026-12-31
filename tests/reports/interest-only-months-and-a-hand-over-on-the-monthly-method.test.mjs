// MONTHLY_ON_BALANCE with interest-only months, handed over after money was paid ahead.
//
// $10,000.00 at 12% for 12 months from 2026-01-01, MONTHLY_ON_BALANCE, THIRTY_360, FIFO, ROUND_HALF_UP, the first 4 months
// interest-only. $100.00 on February 1 and March 1, $5,100.00 on April 1. That day the loan moves to a new system:
// closingSnapshot -> opening. The new system has to list the bills that the old one listed.
//
// All loans made up.  Run:  node --test interest-only-months-and-a-hand-over-on-the-monthly-method.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';

await tp.init();

const usd = (cents) => (cents / 100).toFixed(2);
const pay = (effectiveDate, amountCents) => ({ id: `P-${effectiveDate}`, effectiveDate, amountCents });
const LOAN = (more = {}) => ({
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, interestOnlyPeriods: 4,
  billingModel: 'MONTHLY_ON_BALANCE', convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', ...more,
});
const HAND = '2026-04-01';
const BEFORE = (aheadCents) => [pay('2026-02-01', 10_000), pay('2026-03-01', 10_000), pay(HAND, 10_000 + aheadCents)];
// one run and the run after the hand-over, both seen on `day`, with the payments `later` after it
const both = (loan, aheadCents, day, later = []) => {
  const opening = tp.evaluateServicingLoan({ ...loan, deposits: BEFORE(aheadCents), snapshotDate: HAND }).closingSnapshot;
  return [
    tp.evaluateServicingLoan({ ...loan, deposits: [...BEFORE(aheadCents), ...later], snapshotDate: day }),
    tp.evaluateServicingLoan({ ...loan, opening, deposits: later, snapshotDate: day }),
  ];
};
const open = (r) => r.bills.filter((b) => b.dueDate > HAND).map((b) => usd(b.remainingDueCents));
const total = (r) => r.bills.filter((b) => b.dueDate > HAND).map((b) => usd(b.totalDueCents));
const paidAsListed = (loan, aheadCents, until) => both(loan, aheadCents, HAND)[0].bills
  .filter((b) => b.dueDate > HAND && b.dueDate <= until && b.remainingDueCents > 0).map((b) => pay(b.dueDate, b.remainingDueCents));

test('the regular payment is $1,306.90: 8 payments for $10,000.00 at 1% a month', () => {
  assert.equal(Math.round(1_000_000 * 0.01 / (1 - 1.01 ** -8)), 130_690);
  assert.equal(both(LOAN(), 500_000, HAND)[0].closingSnapshot.regularPaymentCents, 130_690);
});

test('$5,000.00 ahead: September asks for $277.60 after the hand-over too, not for $5,250.00', () => {
  const [one, next] = both(LOAN(), 500_000, HAND);
  // the $5,000.00 pay the interest of May ($50.00) and the bills of June, July and August, and $1,029.30 of September
  assert.deepEqual(open(one), ['0.00', '0.00', '0.00', '0.00', '277.60', '1306.90', '1306.90', '1306.90', '1174.65']);
  assert.deepEqual(open(next), open(one));
  assert.deepEqual(total(next), total(one));
});

test('$3,000.00 and $1,700.00 ahead: no bill is two or three times as high', () => {
  for (const [loan, ahead] of [[LOAN(), 300_000], [LOAN({ interestOnlyPeriods: 6 }), 170_000], [LOAN({ partialMonths: 'BY_DAYS' }), 300_000]]) {
    const [one, next] = both(loan, ahead, HAND);
    assert.deepEqual(total(next), total(one));
  }
});

test('a missed bill is past due after the hand-over too: October, November and December', () => {
  for (const [paidUntil, day] of [['2026-09-30', '2026-10-20'], ['2026-10-31', '2026-11-20'], ['2026-11-30', '2026-12-20']]) {
    const [one, next] = both(LOAN(), 500_000, day, paidAsListed(LOAN(), 500_000, paidUntil));
    assert.equal(usd(one.summary.totalPastDueCents), '1306.90', day);
    assert.equal(usd(next.summary.totalPastDueCents), '1306.90', day);
    assert.deepEqual([one.highlights.daysPastDue, next.highlights.daysPastDue], [19, 19], day);
  }
});

test('the hand-over says what the plan stands on: $10,000.00 when the regular bills begin', () => {
  assert.equal(both(LOAN(), 500_000, HAND)[0].closingSnapshot.scheduledPrincipalCents, 1_000_000);
});

test('control: the payoff is the same with and without the hand-over', () => {
  for (const day of [HAND, '2026-06-15', '2026-12-01']) { const [one, next] = both(LOAN(), 500_000, day); assert.equal(next.summary.payoffQuoteCents, one.summary.payoffQuoteCents, day); }
});

test('control: nothing paid ahead, and a loan without interest-only months', () => {
  for (const [loan, ahead] of [[LOAN(), 0], [LOAN({ interestOnlyPeriods: 0 }), 300_000]]) {
    const before = [pay('2026-02-01', loan.interestOnlyPeriods ? 10_000 : 88_849), pay('2026-03-01', loan.interestOnlyPeriods ? 10_000 : 88_849), pay(HAND, (loan.interestOnlyPeriods ? 10_000 : 88_849) + ahead)];
    const one = tp.evaluateServicingLoan({ ...loan, deposits: before, snapshotDate: HAND });
    assert.deepEqual(total(tp.evaluateServicingLoan({ ...loan, opening: one.closingSnapshot, deposits: [], snapshotDate: HAND })), total(one));
  }
});
