// MONTHLY_ON_BALANCE: a new agreement (MODIFY, pastDueBills: 'KEEP' = default) and a payment on the same day or a few days before.
//
// $10,000.00 at 12% for 12 months from 2026-01-01, THIRTY_360, FIFO, ROUND_HALF_UP. On January 25 the borrower pays $1,000.00.
// It pays the January bill early, so all of January is charged: $100.00 of interest and $900.00 of principal, $9,100.00 are left,
// and nothing more is owed until February 1. The same day a new agreement is made: 10 payments from March 1, the same rate.
//
// All loans made up.  Run:  node --test a-new-agreement-and-a-payment-that-day-monthly-interest.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';

await tp.init();

const usd = (cents) => (cents / 100).toFixed(2);
const pay = (effectiveDate, amountCents) => [{ id: 'P', effectiveDate, amountCents }];
const AGREED = { id: 'M', type: 'MODIFY', effectiveDate: '2026-01-25', firstDueDate: '2026-03-01', payments: 10 };
const LOAN = (more = {}) => ({
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12,
  billingModel: 'MONTHLY_ON_BALANCE', convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', ...more,
});
const payoff = (loan, snapshotDate) => usd(tp.evaluateServicingLoan({ ...loan, snapshotDate }).summary.payoffQuoteCents);
const plan = (loan, snapshotDate = '2026-01-26') => tp.evaluateServicingLoan({ ...loan, snapshotDate }).bills.filter((b) => b.dueDate >= '2026-02-15').map((b) => b.totalDueCents);

test('$1,000.00 paid and agreed on January 25: the payoff is $9,100.00, January is charged once', () => {
  for (const day of ['2026-01-25', '2026-01-26', '2026-02-01']) assert.equal(payoff(LOAN({ deposits: pay('2026-01-25', 100_000), changes: [AGREED] }), day), '9100.00', day);
});

test('the new agreement alone changes nothing about what is owed that day', () => {
  for (const amount of [50_000, 88_849, 100_000, 200_000]) {
    const paid = LOAN({ deposits: pay('2026-01-25', amount) });
    assert.equal(payoff({ ...paid, changes: [AGREED] }, '2026-01-26'), payoff(paid, '2026-01-26'), `$${usd(amount)} paid`);
  }
});

test('ten equal payments for $9,100.00 at 1% a month from March 1: $960.80', () => {
  const payment = 9_100 * 0.01 / (1 - 1.01 ** -10);
  assert.equal(payment.toFixed(2), '960.80');
  // paid on the day of the agreement, one day before and five days before: January is charged in full each time
  for (const day of ['2026-01-25', '2026-01-24', '2026-01-20']) {
    const bills = plan(LOAN({ deposits: pay(day, 100_000), changes: [AGREED] }));
    assert.equal(bills.length, 10, day);
    for (const b of bills) assert.ok(Math.abs(b / 100 - payment) < 0.05, `paid on ${day}: ${bills.map(usd).join(' ')}`);
  }
});

test('first payment on February 15: ten equal payments too', () => {
  const bills = plan(LOAN({ deposits: pay('2026-01-20', 100_000), changes: [{ ...AGREED, firstDueDate: '2026-02-15' }] }));
  assert.equal(bills.length, 10);
  assert.ok(Math.max(...bills) - Math.min(...bills) < 10, bills.map(usd).join(' '));
});

test('three late bills, paid on the day of the agreement: one cent more does not raise the payoff', () => {
  const late = (amount) => LOAN({ startDate: '2025-06-01', principalCents: 2_050_000, deposits: pay('2025-09-17', amount), changes: [{ ...AGREED, effectiveDate: '2025-09-17', firstDueDate: '2025-10-01' }] });
  const [exactly, oneCentMore] = [546_420, 546_421].map((amount) => Number(payoff(late(amount), '2025-10-01')));
  assert.ok(oneCentMore <= exactly, `$5,464.20 paid: $${exactly}, $5,464.21 paid: $${oneCentMore}`);
});

test('first payment on February 1, January is charged already: ten times $951.28, and another system takes the loan over', () => {
  const payment = 9_100 * 0.01 / (1 - 1.01 ** -10) / 1.01; // the first payment pays principal only, nine months of interest are left
  assert.equal(payment.toFixed(2), '951.28');
  for (const day of ['2026-01-25', '2026-01-20']) {
    const loan = LOAN({ deposits: pay(day, 100_000), changes: [{ ...AGREED, firstDueDate: '2026-02-01' }] });
    const { closingSnapshot: opening } = tp.evaluateServicingLoan({ ...loan, snapshotDate: '2026-01-28' });
    for (const [name, l] of [['in one piece', loan], ['handed over on January 28', LOAN({ opening })]]) {
      const { bills } = tp.evaluateServicingLoan({ ...l, snapshotDate: '2026-02-10' }), asked = bills.filter((b) => b.remainingDueCents > 0).map((b) => b.totalDueCents);
      assert.equal(asked.length, 10, name);
      for (const b of asked) assert.ok(Math.abs(b / 100 - payment) < 0.05, `paid on ${day}, ${name}: ${asked.map(usd).join(' ')}`);
    }
  }
});

test('control: daily interest and AMORTIZED', () => {
  for (const billingModel of ['DAILY_SIMPLE_INTEREST', 'AMORTIZED']) {
    const bills = plan(LOAN({ billingModel, deposits: pay('2026-01-25', 100_000), changes: [AGREED] }));
    for (const b of bills) assert.ok(Math.abs(b / 100 - 960.58) < 0.05, `${billingModel}: ${bills.map(usd).join(' ')}`);
  }
});

test('control: nothing paid, or paid before the 15 days in which a payment pays the next bill', () => {
  for (const [deposits, first] of [[[], '1066.28'], [pay('2026-01-10', 100_000), '959.65']]) {
    const bills = plan(LOAN({ deposits, changes: [AGREED] }));
    assert.equal(usd(bills[0]), first);
    assert.ok(Math.max(...bills) - Math.min(...bills) < 10, bills.map(usd).join(' '));
  }
});
