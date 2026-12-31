// DAILY_SIMPLE_INTEREST: a loan is handed over in the middle of March, and after that the April 1 bill is skipped
// (SKIP, interest: 'WAIVED' or 'AT_END'). The skip covers the interest of all of March, also of the days before the hand-over.
//
// $10,000.00 at 12% for 12 months from 2026-01-01, THIRTY_360, FIFO, ROUND_HALF_UP. $888.49 is paid on February 1 and on March 6.
// On March 25 the April 1 bill is skipped and its interest is waived. By hand:
//   February 1: 100.00 of interest, 9,211.51 left
//   March 6: 92.12 for February and 15.35 for 5 days of March, 781.02 of principal, 8,430.49 left
//   March 25: March is free, so the 15.35 already paid go on principal: 8,415.14
//   April 20: 19 days of interest, 8,415.14 x 12% x 19 / 360 = 53.30, payoff $8,468.44
//
// All loans made up.  Run:  node --test handed-over-inside-a-month-that-is-skipped-later.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';

await tp.init();

const usd = (cents) => (cents / 100).toFixed(2);
const pay = (...list) => list.map(([effectiveDate, amountCents]) => ({ id: `P-${effectiveDate}`, effectiveDate, amountCents }));
const LOAN = (interest, deposits, more = {}) => ({
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel: 'DAILY_SIMPLE_INTEREST',
  convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', contractPaymentCents: 88_849, deposits,
  changes: [{ id: 'S', type: 'SKIP', effectiveDate: '2026-03-25', dueDate: '2026-04-01', interest }], ...more,
});
const see = (loan, snapshotDate) => tp.evaluateServicingLoan({ ...loan, snapshotDate });
const later = (list, day) => list.filter((x) => x.effectiveDate > day);
// the hand-over: closingSnapshot -> opening, and only what happens after that day
const handOver = (loan, days) => days.reduce((l, day) => ({ ...l, opening: see(l, day).closingSnapshot, deposits: later(l.deposits, day), changes: later(l.changes, day) }), loan);
const DAY = '2026-04-20';
const numbers = (r) => `payoff ${usd(r.summary.payoffQuoteCents)}, principal ${usd(r.summary.remainingPrincipalCents)}`;

const ON_TIME = pay(['2026-02-01', 88_849], ['2026-03-01', 88_849]);
const MARCH_6 = pay(['2026-02-01', 88_849], ['2026-03-06', 88_849]);
const TOO_LITTLE = pay(['2026-02-01', 88_849], ['2026-03-06', 68_849]);
const NOTHING_SINCE = pay(['2026-02-01', 88_849]);
const EXTRA = pay(['2026-02-01', 88_849], ['2026-03-01', 88_849], ['2026-03-10', 30_000]);

test('the March bill paid on March 6, handed over on March 15: payoff $8,468.44, the $15.35 are given back', () => {
  const loan = LOAN('WAIVED', MARCH_6);
  assert.equal(numbers(see(loan, DAY)), 'payoff 8468.44, principal 8415.14');
  assert.equal(numbers(see(handOver(loan, ['2026-03-15']), DAY)), 'payoff 8468.44, principal 8415.14');
});

test('every bill paid on time, handed over on March 15 and again on March 21: still $8,468.44', () => {
  // 0.27.0 asks for $39.27 more: March 1 to 15, 14 days on 8,415.14
  assert.equal(numbers(see(handOver(LOAN('WAIVED', ON_TIME), ['2026-03-15', '2026-03-21']), DAY)), 'payoff 8468.44, principal 8415.14');
});

test('five borrowers, one to three hand-overs before the skip is agreed: the numbers of one run', () => {
  for (const interest of ['WAIVED', 'AT_END']) {
    for (const [who, deposits] of Object.entries({ ON_TIME, MARCH_6, TOO_LITTLE, NOTHING_SINCE, EXTRA })) {
      const loan = LOAN(interest, deposits);
      for (const days of [['2026-03-15'], ['2026-03-15', '2026-03-21'], ['2026-02-20', '2026-03-15'], ['2026-03-05', '2026-03-12', '2026-03-20'], ['2026-03-15', '2026-04-05']]) {
        const [one, next] = [see(loan, DAY), see(handOver(loan, days), DAY)];
        const off = Math.abs(one.summary.payoffQuoteCents - next.summary.payoffQuoteCents);
        // AT_END: the snapshot doesn't say on which day the $15.35 were paid, which is worth a few cents of interest on them
        assert.ok(off <= (interest === 'AT_END' ? 10 : 1), `${interest}, ${who}, handed over ${days}: ${numbers(next)}, one run: ${numbers(one)}`);
      }
    }
  }
});

test('the certificate accepts the loan after the hand-over', () => {
  for (const interest of ['WAIVED', 'AT_END']) {
    const c = tp.certifyServicingLoan({ ...handOver(LOAN(interest, MARCH_6), ['2026-03-15']), snapshotDate: DAY });
    assert.deepEqual(c.invariants.filter((i) => !i.passed).map((i) => i.id), []);
  }
});

test("control: interest: 'NEXT_BILL' and 'NEXT_PAYMENTS', where nothing is given up", () => {
  for (const interest of ['NEXT_BILL', 'NEXT_PAYMENTS']) {
    for (const deposits of [ON_TIME, MARCH_6]) assert.equal(numbers(see(handOver(LOAN(interest, deposits), ['2026-03-15', '2026-03-21']), DAY)), numbers(see(LOAN(interest, deposits), DAY)), interest);
  }
});

test('control: the other two models', () => {
  for (const billingModel of ['MONTHLY_ON_BALANCE', 'AMORTIZED']) {
    const loan = LOAN('WAIVED', MARCH_6, { billingModel });
    assert.equal(numbers(see(handOver(loan, ['2026-03-15']), DAY)), numbers(see(loan, DAY)), billingModel);
  }
});
