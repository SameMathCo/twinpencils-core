// More than the bill, paid on the day a new payment is worked out (RATE, TERM, MODIFY).
// ADR 0011: "Phase 6 runs before Phase 7: The $1,000.00 deposit reduces principal to $7,415.14 first. Phase 7 recalculates on
// $7,415.14", and "paying more than due or extra principal lowers the new payment".
//
// The loan of ADR 0011: $10,000.00 at 12% for 12 months from 2026-01-01, THIRTY_360, FIFO, ROUND_HALF_UP, $888.49 on February 1.
// On March 1 the rate goes to 6% with payment: 'RECALCULATE', and the borrower pays $1,888.49: the March bill and $1,000.00.
//
// All loans made up.  Run:  node --test more-than-the-bill-on-the-day-of-a-new-payment.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';

await tp.init();

const usd = (cents) => (cents / 100).toFixed(2);
const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE'];
const BILL = 88_849;
const LOAN = (billingModel, change, payments) => ({
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel,
  convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', changes: [{ id: 'C', effectiveDate: '2026-03-01', ...change }],
  deposits: payments.map(([effectiveDate, amountCents], i) => ({ id: `P${i}`, effectiveDate, amountCents })), snapshotDate: '2026-03-05',
});
const RATE = (annualRatePct) => ({ type: 'RATE', annualRatePct, payment: 'RECALCULATE' });
const later = (loan) => tp.evaluateServicingLoan(loan).bills.filter((b) => b.dueDate > '2026-03-01');
// the bills nobody has paid anything on yet
const newBills = (loan) => later(loan).filter((b) => b.totalPaidCents === 0).map((b) => b.totalDueCents);
const paid = (amount, day = '2026-03-01') => (day === '2026-03-01' ? [['2026-02-01', BILL], [day, amount]]
  : day < '2026-03-01' ? [['2026-02-01', BILL], [day, amount]] : [['2026-02-01', BILL], ['2026-03-01', BILL], [day, amount - BILL]]);

test('the example of ADR 0011: 6% from March 1, $1,000.00 more than the bill that day', () => {
  // $7,415.14 is left. The $1,000.00 pay April ($864.83) and $135.17 of May, so May still asks for $729.66. Two months of interest
  // are in it, the rest is principal, and eight equal payments at 0.5% a month pay what is left.
  const left = 7_415.14 * (1 + 2 * 0.005) - 729.66;
  const payment = left * 0.005 / (1 - 1.005 ** -8);
  assert.equal(payment.toFixed(2), '864.08');
  for (const model of MODELS) {
    const bills = newBills(LOAN(model, RATE(6), paid(188_849)));
    assert.equal(bills.length, 8, model);
    for (const b of bills) assert.ok(Math.abs(b / 100 - payment) < 0.05, `${model}: ${bills.map(usd).join(' ')}`);
  }
});

test('the more is paid that day, the lower the new payment: 8% from March 1', () => {
  for (const model of MODELS) {
    let before = Infinity;
    for (const more of [0, 10_000, 50_000, 100_000, 200_000]) {
      const bills = newBills(LOAN(model, RATE(8), paid(BILL + more)));
      assert.ok(bills[0] <= before, `${model}, $${usd(more)} more: $${usd(bills[0])}, with less paid $${usd(before)}`);
      assert.ok(Math.abs(bills[0] - bills.at(-1)) < 20, `${model}, $${usd(more)} more: ${bills.map(usd).join(' ')}`);
      before = bills[0];
    }
  }
});

test('three more payments (TERM): eleven equal new bills, none empty', () => {
  for (const model of MODELS) {
    const bills = newBills(LOAN(model, { type: 'TERM', addPayments: 3, payment: 'RECALCULATE' }, paid(188_849)));
    assert.equal(bills.length, 11, model);
    assert.ok(Math.max(...bills) - Math.min(...bills) < 10, `${model}: ${bills.map(usd).join(' ')}`);
  }
});

test('a new agreement (MODIFY) over 10 payments at 8%: $7,415.14 in ten equal payments', () => {
  const payment = 7_415.14 * (0.08 / 12) / (1 - (1 + 0.08 / 12) ** -10); // 768.97
  for (const model of MODELS) {
    const bills = newBills(LOAN(model, { type: 'MODIFY', firstDueDate: '2026-04-01', payments: 10, annualRatePct: 8 }, paid(188_849)));
    assert.equal(bills.length, 10, model);
    for (const b of bills) assert.ok(Math.abs(b / 100 - payment) < 0.05, `${model}: ${bills.map(usd).join(' ')}`);
  }
});

test('a new agreement that forgives the unpaid interest: no last bill that is higher than the others', () => {
  // nothing paid since the start, agreed on March 10, that day one, two or a little more than two bills are paid
  for (const model of MODELS) {
    for (const amount of [BILL, 2 * BILL, 2 * BILL + 10_000]) {
      const change = { type: 'MODIFY', effectiveDate: '2026-03-10', firstDueDate: '2026-04-01', payments: 10, unpaidInterest: 'FORGIVE' };
      const bills = newBills({ ...LOAN(model, change, [['2026-03-10', amount]]), snapshotDate: '2026-03-10' });
      assert.ok(Math.abs(bills[0] - bills.at(-1)) < 20, `${model}, $${usd(amount)} paid: ${bills.map(usd).join(' ')}`);
    }
  }
});

test('a bill was already late: both bills due and $3,000.00 more, paid on the day of TERM +3', () => {
  // Nothing paid on February 1. On March 1 $200.00 of interest are taken and $4,576.98 of principal, so $5,423.02 are left. The $3,000.00
  // pay April to July ($693.53 each) and $225.88 of August. Five months of interest later August still asks for $467.65, and eight equal
  // payments at 1% a month pay the rest.
  const left = 5_423.02 * (1 + 5 * 0.01) - 467.65;
  const payment = left * 0.01 / (1 - 1.01 ** -8);
  assert.equal(payment.toFixed(2), '683.06');
  for (const model of MODELS) {
    const bills = newBills(LOAN(model, { type: 'TERM', addPayments: 3, payment: 'RECALCULATE' }, [['2026-03-01', 2 * BILL + 300_000]]));
    assert.equal(bills.length, 8, model);
    for (const b of bills) assert.ok(Math.abs(b / 100 - payment) < 0.05, `${model}: ${bills.map(usd).join(' ')}`);
  }
});

test('one day earlier or later changes the new payment by less than $2.00', () => {
  for (const model of MODELS) {
    const [before, same, after] = ['2026-02-28', '2026-03-01', '2026-03-02'].map((day) => newBills(LOAN(model, RATE(6), paid(188_849, day)))[0]);
    assert.ok(Math.abs(same - before) < 200 && Math.abs(same - after) < 200, `${model}: ${[before, same, after].map(usd).join(', ')}`);
  }
});

test('control: nothing, one cent, half or all of the bill gives the same new payment (ADR 0011)', () => {
  for (const model of MODELS) {
    const first = [0, 1, 44_424, BILL].map((amount) => later(LOAN(model, RATE(6), paid(amount).filter(([, a]) => a)))[0].totalDueCents);
    assert.deepEqual(first.map(usd), ['864.83', '864.83', '864.83', '864.83'], model);
  }
});

test('control: AMORTIZED', () => {
  const bills = newBills(LOAN('AMORTIZED', RATE(6), paid(188_849)));
  assert.ok(Math.max(...bills) - Math.min(...bills) < 10, bills.map(usd).join(' '));
});
