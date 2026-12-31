// The rest of a loan is given up: with smallBalanceCents at the end, or with FORGIVE and forgiveRemaining at any time.
// What is given up is what was owed on that day: the payoff of the same loan without the write-off.
//
// $10,000.00 at 12% for 12 months from 2026-01-01, $888.49 a month, THIRTY_360, FIFO, ROUND_HALF_UP, smallBalanceCents 499.
//
// All loans made up.  Run:  node --test what-is-written-off-is-what-was-owed.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';

await tp.init();

const usd = (cents) => (cents / 100).toFixed(2);
const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
const BASE = (billingModel, more = {}) => ({
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel,
  convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', ...more,
});
const seen = (loan, snapshotDate) => tp.evaluateServicingLoan({ ...loan, snapshotDate });
// every bill paid on its due date, the last one short by `short` cents
const paid = (model, short) => seen(BASE(model), '2026-01-01').bills.map((b, i, all) => ({ id: `P${i}`, effectiveDate: b.dueDate, amountCents: b.totalDueCents - (i === all.length - 1 ? short : 0) }));
const credit = (effectiveDate, cents) => ({ interestAdjustments: [{ id: 'A', effectiveDate, amountCents: -cents }] });
const failed = (loan, day) => tp.certifyServicingLoan({ ...loan, snapshotDate: day }).invariants.filter((i) => !i.passed).map((i) => `${i.id}: ${i.detail}`);

test('$7.00 are open, a $4.00 interest credit comes 9 days later: $3.02 are owed, and $3.02 are written off', () => {
  for (const model of MODELS) {
    const loan = BASE(model, { deposits: paid(model, 700), ...credit('2027-01-10', 400) });
    assert.equal(usd(seen(loan, '2027-01-10').summary.payoffQuoteCents), '3.02', `${model}, without the rule`);
    for (const day of ['2027-01-10', '2027-03-01']) assert.equal(`${model}, seen ${day}: ${usd(seen({ ...loan, smallBalanceCents: 499 }, day).summary.writtenOffSmallBalanceCents)}`, `${model}, seen ${day}: 3.02`);
  }
});

test('whatever the credit: never more than smallBalanceCents, always what was owed', () => {
  for (const model of MODELS) {
    for (let cents = 210; cents <= 700; cents += 35) {
      const loan = BASE(model, { deposits: paid(model, 700), ...credit('2027-01-10', cents) });
      const owed = seen(loan, '2027-01-10').summary.payoffQuoteCents;
      if (owed <= 0 || owed > 499) continue;
      const off = seen({ ...loan, smallBalanceCents: 499 }, '2027-03-01').summary.writtenOffSmallBalanceCents;
      assert.equal(`${model}, credit $${usd(cents)}: ${usd(off)}`, `${model}, credit $${usd(cents)}: ${usd(owed)}`);
    }
  }
});

test('FORGIVE with forgiveRemaining on April 16 after a $100.00 credit: $7,548.85 are given up', () => {
  // $7,610.80 of principal and $38.05 of interest for 15 days, less $100.00
  for (const model of MODELS) {
    const loan = BASE(model, { deposits: paid(model, 0).slice(0, 3), ...credit('2026-04-16', 10_000) });
    assert.equal(usd(seen(loan, '2026-04-16').summary.payoffQuoteCents), '7548.85', `${model}, owed`);
    const closed = { ...loan, changes: [{ type: 'FORGIVE', id: 'F', effectiveDate: '2026-04-16', forgiveRemaining: true }] };
    assert.equal(usd(seen(closed, '2026-04-30').summary.totalForgivenCents), '7548.85', model);
  }
});

test('a $25.00 fee after the write-off is owed, and the certificate agrees', () => {
  for (const model of MODELS) {
    const loan = BASE(model, { deposits: paid(model, 300), smallBalanceCents: 499, fees: [{ id: 'F', effectiveDate: '2027-01-10', amountCents: 2_500, label: 'letter' }] });
    const s = seen(loan, '2027-02-01').summary;
    assert.equal(`${usd(s.writtenOffSmallBalanceCents)} ${usd(s.payoffQuoteCents)}`, '3.00 25.00', model);
    assert.deepEqual(failed(loan, '2027-02-01'), [], model);
  }
});

test('control: the same fee on a loan that was paid in full', () => {
  for (const model of MODELS) {
    const loan = BASE(model, { deposits: paid(model, 0), fees: [{ id: 'F', effectiveDate: '2027-01-10', amountCents: 2_500, label: 'letter' }] });
    assert.equal(usd(seen(loan, '2027-02-01').summary.payoffQuoteCents), '25.00', model);
    assert.deepEqual(failed(loan, '2027-02-01'), [], model);
  }
});

test('control: without a credit $3.00 are written off, and a cent afterwards changes nothing', () => {
  for (const model of MODELS) {
    const loan = BASE(model, { deposits: [...paid(model, 300), { id: 'X', effectiveDate: '2027-02-05', amountCents: 1 }], smallBalanceCents: 499 });
    for (const day of ['2027-01-01', '2027-02-04']) assert.equal(usd(seen(loan, day).summary.writtenOffSmallBalanceCents), '3.00', `${model}, seen ${day}`);
    assert.equal(seen(loan, '2027-02-04').highlights.isPaidInFull, true, model);
  }
});
