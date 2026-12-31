// A late payment covers the open bill and a part of the next one. Then a part of it goes back.
// Decision 0001: "from the refund date on the loan looks as if only the money that was kept had been paid." So the interest and the
// principal that stay paid are those of a payment of the kept amount.
//
// $10,000.00 at 12% for 12 months from 2026-01-01, $888.49 a month, MONTHLY_ON_BALANCE, THIRTY_360, FIFO, ROUND_HALF_UP.
// The February bill is paid on time. On March 18 come $1,200.00: $888.49 for the March bill, $311.51 for the April bill.
// March bill: 1% of $9,211.51 = $92.12 of interest, $796.37 of principal.
//
// All loans made up.  Run:  node --test a-refund-of-a-late-payment-that-reached-the-next-bill.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';

await tp.init();

const usd = (cents) => (cents / 100).toFixed(2);
const LOAN = (billingModel, more = {}) => ({
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel,
  convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO', snapshotDate: '2026-03-25', ...more,
});
const run = (loan, paid, back = 0) => tp.evaluateServicingLoan({
  ...loan,
  deposits: [
    { id: 'P1', effectiveDate: '2026-02-01', amountCents: 88_849 },
    { id: 'P2', effectiveDate: '2026-03-18', amountCents: paid, ...(back ? { refunds: [{ id: 'R', effectiveDate: '2026-03-25', amountCents: back }] } : {}) },
  ],
});
// what the money of March 18 that was kept has paid
const kept = (r) => `${usd(r.depositTraces[1].allocatedInterestCents)} interest, ${usd(r.depositTraces[1].allocatedPrincipalCents)} principal`;
const principal = (r) => usd(r.summary.remainingPrincipalCents);

test('$700.00 of the $1,200.00 go back: the $500.00 that stay pay $92.12 of interest and $407.88 of principal', () => {
  const r = run(LOAN('MONTHLY_ON_BALANCE'), 120_000, 70_000);
  assert.equal(kept(r), '92.12 interest, 407.88 principal');
  assert.equal(principal(r), (9_211.51 - 407.88).toFixed(2));
  assert.equal(usd(r.summary.payoffQuoteCents), '8869.13');
});

test('exactly the part for the April bill goes back: the March bill stays paid, with its own interest', () => {
  const r = run(LOAN('MONTHLY_ON_BALANCE'), 120_000, 31_151);
  assert.equal(kept(r), '92.12 interest, 796.37 principal');
  assert.equal(principal(r), '8415.14');
});

test('whatever is kept, the split is the one of a payment of that amount', () => {
  for (const more of [{}, { regularPaymentsCountFrom: 'DUE_DATE' }, { partialMonths: 'BY_DAYS' }, { allocationStrategy: 'LIFO' }]) {
    for (const paid of [100_000, 120_000, 2 * 88_849]) {
      for (const keep of [5_000, 20_000, 50_000, 80_000, 88_848, 88_849]) {
        const loan = LOAN('MONTHLY_ON_BALANCE', more), smaller = run(loan, keep), sentBack = run(loan, paid, paid - keep);
        const label = `${JSON.stringify(more)}, $${usd(keep)} of $${usd(paid)} kept`;
        assert.equal(kept(sentBack), kept(smaller), label);
        assert.equal(principal(sentBack), principal(smaller), label);
      }
    }
  }
});

test('control: only a part of the money for the April bill goes back, and both bills keep their interest', () => {
  const loan = LOAN('MONTHLY_ON_BALANCE');
  assert.equal(kept(run(loan, 120_000, 20_000)), kept(run(loan, 100_000)));
});

test('control: DAILY_SIMPLE_INTEREST and AMORTIZED', () => {
  for (const model of ['DAILY_SIMPLE_INTEREST', 'AMORTIZED']) {
    for (const keep of [20_000, 50_000, 88_849]) {
      const smaller = run(LOAN(model), keep), sentBack = run(LOAN(model), 120_000, 120_000 - keep);
      assert.equal(kept(sentBack), kept(smaller), `${model}, $${usd(keep)} kept`);
      assert.equal(principal(sentBack), principal(smaller), `${model}, $${usd(keep)} kept`);
    }
  }
});
