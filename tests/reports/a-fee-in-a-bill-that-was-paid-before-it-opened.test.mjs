// A fee inside a bill (perTermFees), daily and monthly interest, when the bill is paid before it opens.
// Guide, page 10: with feesCountTowardDelinquency left out, a payment of the regular amount doesn't leave a bill open by the fee.
//
// $10,000.00 at 12% for 12 months from 2026-01-01, $888.49 a month, THIRTY_360, FIFO, ROUND_HALF_UP. A $5.00 fee belongs to the
// March bill, a late fee of $15.00 comes 10 days after a due date. The borrower pays four times $888.49 for four bills, March and
// April together on February 10.
//
// All loans made up.  Run:  node --test a-fee-in-a-bill-that-was-paid-before-it-opened.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';

await tp.init();

const usd = (cents) => (cents / 100).toFixed(2);
const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE'];
const LOAN = (billingModel, more = {}) => ({
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, contractPaymentCents: 88_849, billingModel,
  convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP',
  perTermFees: [{ period: 2, feeCents: 500, label: 'Fee', kind: 'OTHER', financeCharge: false }],
  lateFeeRule: { graceDays: 10, calculation: { mode: 'FLAT_CENTS', flatCents: 1_500 }, applyToLoan: true }, ...more,
});
const run = (loan, paid, snapshotDate) => tp.evaluateServicingLoan({ ...loan, deposits: paid.map(([effectiveDate, amountCents], i) => ({ id: `P${i}`, effectiveDate, amountCents })), snapshotDate });
const state = (r) => `past due ${usd(r.summary.totalPastDueCents)}, late fees ${r.lateFees.length}`;
const AHEAD = [['2026-02-01', 88_849], ['2026-02-10', 2 * 88_849], ['2026-05-01', 88_849]];

test('four times $888.49 for four bills: nothing is past due and no late fee comes', () => {
  for (const model of MODELS) {
    const r = run(LOAN(model), AHEAD, '2026-05-20');
    assert.equal(state(r), 'past due 0.00, late fees 0', model);
    assert.equal(usd(r.bills.find((b) => b.dueDate === '2026-05-01').remainingDueCents), '0.00', model);
  }
});

test('the May payment in two parts on the same day', () => {
  for (const model of MODELS) {
    for (const part of [1, 500, 50_000]) assert.equal(state(run(LOAN(model), [...AHEAD.slice(0, 2), ['2026-05-01', 88_849 - part], ['2026-05-01', part]], '2026-05-20')), 'past due 0.00, late fees 0', `${model}, last part $${usd(part)}`);
  }
});

test('a borrower who pays every bill as it is listed owes nothing at the end', () => {
  // $1,000.00 on September 1 and on September 18, 2025, then from November 25 on what is listed that day
  const loan = LOAN('DAILY_SIMPLE_INTEREST', { startDate: '2025-08-01', contractPaymentCents: undefined });
  const paid = [['2025-09-01', 100_000], ['2025-09-18', 100_000]];
  const look = run(loan, paid, '2025-11-25');
  const late = look.bills.filter((b) => b.dueDate <= '2025-11-25').reduce((s, b) => s + b.remainingDueCents, 0);
  if (late > 0) paid.push(['2025-11-25', late]);
  for (const b of look.bills) if (b.dueDate > '2025-11-25' && b.remainingDueCents > 0) paid.push([b.dueDate, b.remainingDueCents]);
  const end = run(loan, paid, '2026-08-01');
  assert.equal(usd(end.summary.payoffQuoteCents), '0.00', `late fees: ${end.lateFees.length}, ${look.lateFees.length} of them from before`);
  const c = tp.certifyServicingLoan({ ...loan, deposits: paid.filter(([d]) => d <= '2025-11-25').map(([effectiveDate, amountCents], i) => ({ id: `P${i}`, effectiveDate, amountCents })), snapshotDate: '2025-11-25' });
  assert.deepEqual(c.invariants.filter((i) => !i.passed).map((i) => i.id), []);
});

test('control: the regular amount on every due date, and with the fee', () => {
  for (const model of MODELS) {
    for (const march of [88_849, 89_349]) {
      const paid = [['2026-02-01', 88_849], ['2026-03-01', march], ['2026-04-01', 88_849], ['2026-05-01', 88_849]];
      assert.equal(state(run(LOAN(model), paid, '2026-05-20')), 'past due 0.00, late fees 0', `${model}, $${usd(march)} in March`);
    }
  }
});

test('control: $5.00 less than the bill in May is still $5.00 short', () => {
  for (const model of MODELS) {
    const paid = [['2026-02-01', 88_849], ['2026-03-01', 88_849], ['2026-04-01', 88_849], ['2026-05-01', 88_349]];
    assert.equal(state(run(LOAN(model, { perTermFees: undefined }), paid, '2026-05-20')), 'past due 5.00, late fees 1', model);
  }
});

test('control: AMORTIZED', () => {
  assert.equal(state(run(LOAN('AMORTIZED'), AHEAD, '2026-05-20')), 'past due 0.00, late fees 0');
});
