// A refund of part of a late payment. Decision 0001: "from the refund date on the loan looks as if only the money that was
// kept had been paid." So the interest and the principal that stay paid are those of a payment of the kept amount.
//
// $15,000.00 at 6% for 24 months from 2026-01-01, DAILY_SIMPLE_INTEREST, THIRTY_360, FIFO, ROUND_HALF_UP. Nothing is paid until
// June 1, then $1,000.00. $500.00 of it goes back on June 11, $500.00 are kept.
// June 1: 150 days of interest, 15,000.00 x 6% x 150 / 360 = $375.00. The $500.00 pay that first, and $125.00 of principal.
//
// All loans made up.  Run:  node --test a-refund-of-part-of-a-late-payment.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';

await tp.init();

const usd = (cents) => (cents / 100).toFixed(2);
const TERMS = { id: 'L', name: 'L', startDate: '2026-01-01', convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO' };
const BIG = { ...TERMS, principalCents: 1_500_000, annualRatePct: 6, termMonths: 24, billingModel: 'DAILY_SIMPLE_INTEREST' };
const BASE = (billingModel, more = {}) => ({ ...TERMS, principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel, ...more });
const run = (loan, day, paid, back, backOn, seen) => tp.evaluateServicingLoan({
  ...loan, snapshotDate: seen,
  deposits: [{ id: 'P', effectiveDate: day, amountCents: paid, ...(back ? { refunds: [{ id: 'R', effectiveDate: backOn, amountCents: back }] } : {}) }],
});
// what the money that was kept has paid: interest, principal
const kept = (r) => [r.depositTraces[0].allocatedInterestCents, r.depositTraces[0].allocatedPrincipalCents].map(usd);

test('$1,000.00 paid five months late, $500.00 sent back: $375.00 of interest and $125.00 of principal stay paid', () => {
  const r = run(BIG, '2026-06-01', 100_000, 50_000, '2026-06-11', '2026-12-01');
  assert.deepEqual(kept(r), ['375.00', '125.00']);
  assert.equal(usd(r.summary.remainingPrincipalCents), '14875.00');
});

test('the payoff on December 1 is $15,320.42', () => {
  // June 1 to June 11 on 14,375.00 (all of the $1,000.00 was there), June 11 to December 1 on 14,875.00
  const interest = 14_375 * 0.06 * 10 / 360 + 14_875 * 0.06 * 170 / 360;
  assert.equal((14_875 + interest).toFixed(2), '15320.42');
  assert.equal(usd(run(BIG, '2026-06-01', 100_000, 50_000, '2026-06-11', '2026-12-01').summary.payoffQuoteCents), '15320.42');
});

// daily: 79 days, 10,000.00 x 12% x 79 / 360 = 263.33. Monthly: January and February, 2 x 100.00
const FIVE_HUNDRED = [['DAILY_SIMPLE_INTEREST', '263.33', '236.67'], ['MONTHLY_ON_BALANCE', '200.00', '300.00']];

test('$1,500.00 paid on March 20, $1,000.00 sent back: the split of a $500.00 payment, daily and monthly interest', () => {
  for (const [model, interest, principal] of FIVE_HUNDRED) {
    assert.deepEqual(kept(run(BASE(model), '2026-03-20', 50_000, 0, '', '2026-03-25')), [interest, principal], `${model}, $500.00 paid`);
    assert.deepEqual(kept(run(BASE(model), '2026-03-20', 150_000, 100_000, '2026-03-25', '2026-03-25')), [interest, principal], `${model}, $1,000.00 sent back`);
  }
});

test('LIFO: the newest bill is paid first, but interest is still paid before principal', () => {
  for (const [model, interest, principal] of FIVE_HUNDRED) {
    const loan = BASE(model, { allocationStrategy: 'LIFO' });
    assert.deepEqual(kept(run(loan, '2026-03-20', 50_000, 0, '', '2026-03-25')), [interest, principal], `${model}, $500.00 paid`);
    assert.deepEqual(kept(run(loan, '2026-03-20', 150_000, 100_000, '2026-03-25', '2026-03-25')), [interest, principal], `${model}, $1,000.00 sent back`);
  }
});

test('whatever is kept of $1,700.00, the split is the one of a payment of that amount', () => {
  for (const model of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE']) {
    for (const keep of [5_000, 10_000, 20_000, 26_333, 40_000, 88_849, 100_000, 120_000]) {
      const paid = run(BASE(model), '2026-03-20', keep, 0, '', '2026-04-15');
      const sentBack = run(BASE(model), '2026-03-20', 170_000, 170_000 - keep, '2026-03-28', '2026-04-15');
      assert.deepEqual(kept(sentBack), kept(paid), `${model}, $${usd(keep)} kept`);
      assert.equal(sentBack.summary.remainingPrincipalCents, paid.summary.remainingPrincipalCents, `${model}, $${usd(keep)} kept`);
    }
  }
});

test('control: AMORTIZED, where every bill keeps its own interest', () => {
  for (const [paid, back] of [[50_000, 0], [150_000, 100_000]]) {
    assert.deepEqual(kept(run(BASE('AMORTIZED'), '2026-03-20', paid, back, '2026-03-25', '2026-03-25')), ['100.00', '400.00']);
  }
});

test('control: a payment on time, partly sent back', () => {
  for (const model of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE']) {
    assert.deepEqual(kept(run(BASE(model), '2026-02-01', 88_849, 38_849, '2026-02-11', '2026-02-20')), ['100.00', '400.00'], model);
  }
});
