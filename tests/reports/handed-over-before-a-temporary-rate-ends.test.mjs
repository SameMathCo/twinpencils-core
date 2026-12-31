// A temporary rate (RATE with `until`, payment: 'RECALCULATE') that ends after a hand-over. On the day it ends the payment is worked
// out again, after the payments of that day (ADR 0011, phase 6 before phase 7). That has to give the same bills after a hand-over.
//
// $10,000.00 at 12% for 12 months from 2026-01-01, THIRTY_360, FIFO, ROUND_HALF_UP. On February 10 a rate of 6% is agreed until
// July 1. Every bill is paid as it is asked. On July 1 the borrower pays the bill and $1,000.00 more. The loan was handed over on June 15.
//
// All loans made up.  Run:  node --test handed-over-before-a-temporary-rate-ends.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';

await tp.init();

const usd = (cents) => (cents / 100).toFixed(2);
const MODELS = ['MONTHLY_ON_BALANCE', 'DAILY_SIMPLE_INTEREST', 'AMORTIZED'];
const LOAN = (billingModel, more = {}) => ({
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel,
  convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP',
  changes: [{ id: 'R', type: 'RATE', effectiveDate: '2026-02-10', until: '2026-07-01', annualRatePct: 6, payment: 'RECALCULATE' }], ...more,
});
const deposits = (paid) => paid.map(([effectiveDate, amountCents], i) => ({ id: `P${i}-${effectiveDate}`, effectiveDate, amountCents }));
const run = (loan, paid, snapshotDate, more = {}) => tp.evaluateServicingLoan({ ...loan, deposits: deposits(paid), snapshotDate, ...more });
// one run, and the run after one or more hand-overs (closingSnapshot -> opening, only what comes after that day)
const both = (loan, paid, days, seen) => {
  let opening, from = '';
  const rest = (list, day) => list.filter((x) => (x.effectiveDate ?? x[0]) > day);
  for (const day of days) {
    opening = run({ ...loan, changes: rest(loan.changes, from), ...(opening && { opening }) }, rest(paid, from).filter(([d]) => d <= day), day).closingSnapshot;
    from = day;
  }
  return [run(loan, paid, seen), run({ ...loan, opening, changes: rest(loan.changes, from) }, rest(paid, from), seen)];
};
const bills = (r, after) => r.bills.filter((b) => b.dueDate > after && b.totalDueCents > 0).map((b) => `${b.dueDate} ${usd(b.remainingDueCents)}`);
/** every bill up to June paid as asked, `june` more on June 1 and `july` more on July 1 */
const asAsked = (loan, june, july) => {
  const paid = [];
  for (const [day, more] of [['2026-02-01', 0], ['2026-03-01', 0], ['2026-04-01', 0], ['2026-05-01', 0], ['2026-06-01', june], ['2026-07-01', july]]) {
    const due = run(loan, paid, day).bills.filter((b) => b.dueDate <= day).reduce((s, b) => s + b.remainingDueCents, 0);
    if (due + more > 0) paid.push([day, due + more]);
  }
  return paid;
};

test('$1,000.00 more than the bill on July 1, the day the 6% end: the later bills are those of one run', () => {
  for (const model of MODELS) {
    const [one, next] = both(LOAN(model), asAsked(LOAN(model), 0, 100_000), ['2026-06-15'], '2026-07-05');
    assert.deepEqual(bills(next, '2026-07-01'), bills(one, '2026-07-01'), model);
  }
});

test('$1,000.00 more on June 1, before the hand-over', () => {
  for (const model of MODELS) {
    const [one, next] = both(LOAN(model), asAsked(LOAN(model), 100_000, 0), ['2026-06-15'], '2026-07-05');
    assert.deepEqual(bills(next, '2026-07-01'), bills(one, '2026-07-01'), model);
  }
});

test('round amounts instead of the bills, one and two hand-overs', () => {
  const rate = (effectiveDate, until) => [{ id: 'R', type: 'RATE', effectiveDate, until, annualRatePct: 6, payment: 'RECALCULATE' }];
  const k = (...days) => days.map((d) => [d, 100_000]);
  const cases = [
    [LOAN('AMORTIZED', { startDate: '2025-02-01', termMonths: 15, changes: rate('2025-05-09', '2025-08-01') }), [...k('2025-03-01', '2025-04-01', '2025-05-01', '2025-07-01'), ['2025-08-01', 50_000]], ['2025-07-14'], '2025-08-08'],
    [LOAN('DAILY_SIMPLE_INTEREST', { startDate: '2025-05-01', termMonths: 15, changes: rate('2025-08-11', '2025-11-01') }), k('2025-06-01', '2025-07-01', '2025-08-01', '2025-10-01', '2025-11-01'), ['2025-10-26'], '2025-11-01'],
    [LOAN('MONTHLY_ON_BALANCE', { startDate: '2025-05-01', changes: rate('2025-08-06', '2025-11-01') }), k('2025-06-01', '2025-07-01', '2025-09-01', '2025-09-04', '2025-10-01', '2025-11-01'), ['2025-09-16', '2025-10-15'], '2025-11-09'],
  ];
  for (const [loan, paid, days, seen] of cases) {
    const [one, next] = both(loan, paid, days, seen);
    assert.deepEqual(bills(next, seen), bills(one, seen), loan.billingModel);
  }
});

test('control: every bill paid as asked, half of it, or nothing on July 1', () => {
  for (const model of MODELS) {
    for (const july of [0, -40_000]) {
      const [one, next] = both(LOAN(model), asAsked(LOAN(model), 0, july), ['2026-06-15'], '2026-07-05');
      assert.deepEqual(bills(next, '2026-07-01'), bills(one, '2026-07-01'), model);
    }
  }
});

test('control: the payoff is the same with and without the hand-over', () => {
  for (const model of MODELS) {
    const [one, next] = both(LOAN(model), asAsked(LOAN(model), 0, 100_000), ['2026-06-15'], '2026-07-05');
    assert.equal(next.summary.payoffQuoteCents, one.summary.payoffQuoteCents, model);
  }
});
