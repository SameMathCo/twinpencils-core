// The rate of a loan changes tomorrow. What is owed today doesn't depend on it: the payoff is the one of the loan without the
// change, and paying it closes the loan.
//
// $10,000.00 at 12% for 12 months from 2026-01-01, $888.49 a month, THIRTY_360, FIFO, ROUND_HALF_UP. Look on 2026-03-19.
//
// All loans made up.  Run:  node --test a-later-rate-leaves-todays-payoff-alone.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';

await tp.init();

const usd = (cents) => (cents / 100).toFixed(2);
const LOOK = '2026-03-19';
const BASE = (billingModel, more = {}) => ({
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel,
  convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', snapshotDate: LOOK, ...more,
});
const pay = (id, effectiveDate, amountCents, more = {}) => ({ id, effectiveDate, amountCents, ...more });
const bills = [pay('A', '2026-02-01', 88_849), pay('B', '2026-03-01', 88_849)];
const principal = { applyTo: ['PRINCIPAL'] };

const LOANS = {
  'bills paid, $3,000.00 to principal on March 1': { deposits: [...bills, pay('X', '2026-03-01', 300_000, principal)] },
  'bills paid, $3,000.00 to principal on March 10': { deposits: [...bills, pay('X', '2026-03-10', 300_000, principal)] },
  '$3,888.49 on March 1, convertExcessToPrincipal': { convertExcessToPrincipal: true, deposits: [bills[0], pay('B', '2026-03-01', 388_849)] },
  'nothing paid, a $300.00 fee on February 20': { deposits: [], fees: [pay('F', '2026-02-20', 30_000)] },
  'nothing paid, a $300.00 interest credit on February 10': { deposits: [], interestAdjustments: [pay('I', '2026-02-10', -30_000)] },
  '$1,000.00 of the principal come back on March 12': { deposits: [...bills, pay('X', '2026-03-05', 300_000, { ...principal, refunds: [pay('R', '2026-03-12', 100_000, { mode: 'CASH_REFUND' })] })] },
};
const rate = (more = {}) => ({ changes: [{ type: 'RATE', id: 'C', effectiveDate: '2026-03-20', annualRatePct: 6, payment: 'RECALCULATE', ...more }] });
const LATER = {
  'RATE, RECALCULATE': rate(),
  'RATE, REDUCE_BY_INTEREST_SAVED': rate({ payment: 'REDUCE_BY_INTEREST_SAVED' }),
  'a higher rate': rate({ annualRatePct: 20 }),
  'a planned rate': { rateOverrides: [{ effectiveDate: '2026-03-20', annualRatePct: 6, plannedAtOrigination: true }] },
  'RATE, KEEP': rate({ payment: 'KEEP' }),
};
const summary = (loan) => tp.evaluateServicingLoan(loan).summary;
const failed = (loan) => tp.certifyServicingLoan(loan).invariants.filter((i) => !i.passed).map((i) => `${i.id}: ${i.detail}`);

test('$3,000.00 of extra principal, 6% from tomorrow: today $5,465.63 are owed, and they close the loan', () => {
  // $5,415.14 of principal. AMORTIZED counts March on the schedule's balance: $8,415.14 x 12% x 18 / 360 = $50.49
  const loan = { ...BASE('AMORTIZED'), ...LOANS['bills paid, $3,000.00 to principal on March 1'], ...rate() };
  const quote = summary(loan).payoffQuoteCents;
  assert.equal(usd(quote), '5465.63');
  const after = tp.evaluateServicingLoan({ ...loan, deposits: [...loan.deposits, pay('Z', LOOK, quote)] });
  assert.equal(`${usd(after.summary.payoffQuoteCents)} ${after.highlights.isPaidInFull}`, '0.00 true');
});

test('a $300.00 fee and nothing paid: $10,542.61', () => {
  // $10,000.00 + $100.00 + $92.12 of interest on the two bills, $8,415.14 x 12% x 18 / 360 = $50.49, and the fee
  const loan = { ...BASE('AMORTIZED'), ...LOANS['nothing paid, a $300.00 fee on February 20'], ...rate() };
  assert.equal(usd(summary(loan).payoffQuoteCents), '10542.61');
});

test('AMORTIZED: whatever happened before and whatever the change is, today is worth what it is without the change', () => {
  const wrong = [];
  for (const [name, more] of Object.entries(LOANS)) {
    const loan = { ...BASE('AMORTIZED'), ...more };
    const today = summary(loan).payoffQuoteCents;
    for (const [later, change] of Object.entries(LATER)) {
      const quote = summary({ ...loan, ...change }).payoffQuoteCents;
      if (quote !== today) wrong.push(`${name}, ${later}: ${usd(quote)} for ${usd(today)}`);
    }
  }
  assert.deepEqual(wrong, []);
});

test('AMORTIZED: the certificate passes on all of them', () => {
  const wrong = [];
  for (const [name, more] of Object.entries(LOANS)) {
    for (const [later, change] of Object.entries(LATER)) for (const why of failed({ ...BASE('AMORTIZED'), ...more, ...change })) wrong.push(`${name}, ${later}: ${why}`);
  }
  assert.deepEqual(wrong, []);
});

test('the payoffs of generatePayoffSchedule until the day before the change, too', () => {
  const loan = { ...BASE('AMORTIZED', { snapshotDate: '2026-03-12' }), ...LOANS['bills paid, $3,000.00 to principal on March 10'] };
  const list = (l) => tp.generatePayoffSchedule(l, '2026-03-12', LOOK).days.map((d) => `${d.date} ${usd(d.payoffQuoteCents)}`);
  assert.deepEqual(list({ ...loan, ...rate() }), list(loan));
});

test('control: from the day of the change on the new rate counts', () => {
  const loan = { ...BASE('AMORTIZED'), ...LOANS['nothing paid, a $300.00 fee on February 20'], ...rate(), snapshotDate: '2026-03-25' };
  // March 1 to 20 at 12% and 5 days at 6% on $8,415.14: $53.30 + $7.01
  assert.equal(usd(summary(loan).payoffQuoteCents), '10552.43');
});

test('control: DAILY_SIMPLE_INTEREST and MONTHLY_ON_BALANCE', () => {
  for (const model of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE']) {
    for (const [name, more] of Object.entries(LOANS)) {
      const loan = { ...BASE(model), ...more };
      for (const [later, change] of Object.entries(LATER)) assert.equal(usd(summary({ ...loan, ...change }).payoffQuoteCents), usd(summary(loan).payoffQuoteCents), `${model}, ${name}, ${later}`);
    }
  }
});
