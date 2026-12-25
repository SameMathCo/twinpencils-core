// The small findings of running list 7 that have no issue of their own. The numbers in the test names are the ones in the list.
// Run:  node --test running-list-7.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = c => (c < 0 ? '-$' : '$') + (Math.abs(c) / 100).toFixed(2);
const LOAN = {
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1000000, annualRatePct: 12, termMonths: 12, contractPaymentCents: 88849,
  convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO',
};
const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
const pay = (day, amountCents = 88849, more) => ({ id: `${day} ${amountCents}`, effectiveDate: day, amountCents, ...more });
const paid = [pay('2026-02-01'), pay('2026-03-01')]; // February and March, on time
const see = (loan, day) => tp.evaluateServicingLoan({ ...loan, snapshotDate: day });
const owed = (loan, day) => usd(see(loan, day).summary.payoffQuoteCents);
const failed = (loan, day) => tp.certifyServicingLoan({ ...loan, snapshotDate: day }).invariants.filter(i => !i.passed).map(i => i.detail);
const skip = (dueDate, interest) => ({ id: `skip ${dueDate}`, type: 'SKIP', effectiveDate: '2026-02-20', dueDate, interest });
const fees = Array.from({ length: 12 }, (_, k) => ({ period: k + 1, feeCents: 500, label: 'Fee' }));

// The customer pays every open bill on its due date, exactly what it asks. Calls check(due) on the 10th of each of those months.
function payAsAsked(loan, day, check = () => {}) {
  const l = { ...loan, deposits: [...loan.deposits] };
  let last = 0;
  for (let i = 0; i < 24; i++) {
    const next = see(l, day).bills.find(b => b.dueDate > day && b.remainingDueCents > 0);
    if (!next) break;
    day = next.dueDate;
    last = see(l, day).bills.find(b => b.dueDate === day).remainingDueCents;
    if (last > 0) l.deposits.push(pay(day, last));
    check(l, day.slice(0, 8) + '10');
  }
  return { loan: l, day, last };
}

// 1. A $5.00 fee on every bill, and April is skipped. The customer pays every bill as it asks.
for (const billingModel of MODELS) test(`1. ${billingModel}: a fee on every bill, April skipped, every bill paid as asked: never late, nothing left at the end`, () => {
  const loan = { ...LOAN, billingModel, perTermFees: fees, changes: [skip('2026-04-01', 'NEXT_PAYMENTS')], deposits: [] };
  const late = [];
  const end = payAsAsked(loan, '2026-01-01', (l, day) => { const r = see(l, day); if (r.summary.totalPastDueCents || r.highlights.daysPastDue) late.push(`${day}: ${usd(r.summary.totalPastDueCents)} past due, ${r.highlights.daysPastDue} days`); });
  assert.deepEqual(late, []);
  assert.equal(owed(end.loan, end.day), '$0.00');
});

// 2. AMORTIZED: $1,000.00 goes to principal on March 10, and from April 1 a new rate holds. Until then the loan owes what it owes without the new rate.
test('2. AMORTIZED: extra principal on March 10 and a new rate from April 1: until April 1 the payoff is the same as without the new rate', () => {
  const loan = { ...LOAN, billingModel: 'AMORTIZED', deposits: [...paid, pay('2026-03-10', 100000, { applyTo: ['PRINCIPAL'] })] };
  const newRate = { ...loan, changes: [{ id: 'R', type: 'RATE', effectiveDate: '2026-04-01', annualRatePct: 6, payment: 'RECALCULATE' }] };
  assert.equal(owed(loan, '2026-03-10'), usd(841514 + 2525 - 100000)); // $8,415.14 after March's bill, nine days of interest, less the $1,000.00
  for (const day of ['2026-03-10', '2026-03-20', '2026-03-31']) assert.equal(owed(newRate, day), owed(loan, day), `on ${day}`);
});

// 3. DAILY_SIMPLE_INTEREST: April and June are skipped, and the customer is a whole payment ahead. The last bill already says what it will ask.
for (const [interest, extra, last] of [['WAIVED', 88849, '$877.94'], ['WAIVED', 100000, '$875.51'], ['AT_END', 88849, '$1031.74'], ['AT_END', 100000, '$1027.48']])
  test(`3. DAILY_SIMPLE_INTEREST: April and June skipped (${interest}), ${usd(extra)} extra on March 12: the last bill`, () => {
    const loan = { ...LOAN, billingModel: 'DAILY_SIMPLE_INTEREST', changes: [skip('2026-04-01', interest), skip('2026-06-01', interest)], deposits: [...paid, pay('2026-03-12', extra)] };
    assert.equal(usd(payAsAsked(loan, '2026-03-20').last), last); // what it asks when it's due
    assert.equal(usd(see(loan, '2026-03-20').bills.at(-1).totalDueCents), last); // what it says on March 20
    assert.deepEqual(failed(loan, '2026-03-20'), []);
  });

// 4. Handed over in the middle of March: the next system shows what the loan in one piece shows.
const handedOver = (loan, day) => {
  const s = see(loan, day).closingSnapshot, later = list => (list ?? []).filter(e => e.effectiveDate > day);
  return { ...loan, startDate: day, opening: s, principalCents: s.principalCents, termMonths: s.paymentsLeft, contractPaymentCents: s.regularPaymentCents, paymentFrequency: s.paymentFrequency, deposits: later(loan.deposits), changes: later(loan.changes) };
};
const nextBill = (loan, day) => usd(see(loan, day).bills.find(b => b.dueDate > day && b.remainingDueCents > 0).remainingDueCents);
const stop = [{ id: 'stop', type: 'ACCRUAL_SUSPEND', effectiveDate: '2026-03-05' }, { id: 'go', type: 'ACCRUAL_RESUME', effectiveDate: '2026-04-05' }];
const CASES = [ // model, what happens, hand-over, what to look at and when, what's right
  ['DAILY_SIMPLE_INTEREST', 'April skipped (NEXT_BILL), interest stopped from March 5 to April 5', { changes: [skip('2026-04-01', 'NEXT_BILL'), ...stop], deposits: paid }, '2026-03-20', nextBill, '2026-04-20', usd(88849 + 1122)], // March 1 to 5
  ['DAILY_SIMPLE_INTEREST', 'April skipped (NEXT_BILL), then 6% from March 25 with a new payment', { changes: [skip('2026-04-01', 'NEXT_BILL'), { id: 'R', type: 'RATE', effectiveDate: '2026-03-25', annualRatePct: 6, payment: 'RECALCULATE' }], deposits: paid }, '2026-03-20', nextBill, '2026-04-20', usd(86483 + 7574)], // 24 days at 12%, 6 days at 6%
  ['DAILY_SIMPLE_INTEREST', 'April skipped (NEXT_BILL), then three more payments on March 25', { changes: [skip('2026-04-01', 'NEXT_BILL'), { id: 'T', type: 'TERM', effectiveDate: '2026-03-25', addPayments: 3, payment: 'RECALCULATE' }], deposits: paid }, '2026-03-20', nextBill, '2026-04-20', usd(69353 + 8415)], // a month at 12%
  ['AMORTIZED', 'April moved to the 10th, interest stopped from March 5 to April 5', { changes: [{ id: 'D', type: 'DUE_DATE', effectiveDate: '2026-03-02', dueDate: '2026-04-01', newDueDate: '2026-04-10' }, ...stop], deposits: paid }, '2026-03-10', owed, '2026-04-20', usd(841514 + 2525 + 2517)], // March 1 to 5 and April 5 to 10, then ten days on $7,551.90
  ['AMORTIZED', '$500.00 extra on March 12, then a new agreement on March 25', { changes: [{ id: 'C', type: 'MODIFY', effectiveDate: '2026-03-25', firstDueDate: '2026-05-01', payments: 9 }], deposits: [...paid, pay('2026-03-12', 50000)] }, '2026-03-20', owed, '2026-03-25', usd(841514 + 6732 - 50000)], // 24 days
  ['AMORTIZED', '$500.00 extra on March 12, then $1,000.00 forgiven on March 25', { changes: [{ id: 'G', type: 'FORGIVE', effectiveDate: '2026-03-25', principalCents: 100000 }], deposits: [...paid, pay('2026-03-12', 50000)] }, '2026-03-20', owed, '2026-04-01', usd(741514 + 6732 + 1483 - 50000)], // 24 days on $8,415.14, 6 days on $7,415.14
];
for (const [billingModel, what, more, day, look, on, right] of CASES) test(`4. ${billingModel}: ${what}, handed over on ${day}`, () => {
  const loan = { ...LOAN, billingModel, ...more };
  assert.equal(look(loan, on), right, 'in one piece');
  assert.equal(look(handedOver(loan, day), on), right, 'after the hand-over');
});

// 5. AMORTIZED: a $5.00 fee on every bill, and $20.00 of interest is taken off on February 10. The loan is right, and the certificate has to pass.
test('5. AMORTIZED: a fee on every bill and an interest credit: the certificate passes', () => {
  const loan = { ...LOAN, billingModel: 'AMORTIZED', perTermFees: fees, deposits: paid }, credit = { ...loan, interestAdjustments: [{ id: 'I', effectiveDate: '2026-02-10', amountCents: -2000, reason: 'credit' }] };
  assert.equal(see(loan, '2026-03-31').summary.payoffQuoteCents - see(credit, '2026-03-31').summary.payoffQuoteCents, 2000);
  assert.deepEqual(failed(credit, '2026-03-31'), []);
});
