// THIRTY_360_US, paid twice a month, one of the two due days is the 31st: a year has 360 days (#166), not 367.
// Run:  node --test twice-a-month-due-on-the-31st.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = c => (c < 0 ? '-$' : '$') + (Math.abs(c) / 100).toFixed(2);
// $10,000.00 at 12% from December 31, paid back in a year on the 15th and the 31st, 24 payments of $443.21.
const LOAN = {
  id: 'L', name: 'L', startDate: '2025-12-31', principalCents: 1000000, annualRatePct: 12, termMonths: 24, paymentFrequency: 'SEMI_MONTHLY', dueDays: [15, 31],
  billingModel: 'DAILY_SIMPLE_INTEREST', convention: 'THIRTY_360_US', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO', deposits: [],
};
const MODELS = ['DAILY_SIMPLE_INTEREST', 'AMORTIZED'];
const pay = (day, amountCents) => ({ id: day, effectiveDate: day, amountCents });
const plus = (day, n) => new Date(Date.parse(day) + n * 864e5).toISOString().slice(0, 10);
const on = (loan, day) => ({ ...loan, snapshotDate: day, deposits: loan.deposits.filter(p => p.effectiveDate <= day) });
const see = (loan, day) => tp.evaluateServicingLoan(on(loan, day));
const owed = (loan, day) => usd(see(loan, day).summary.payoffQuoteCents);
const failed = (loan, day) => tp.certifyServicingLoan(on(loan, day)).invariants.filter(i => !i.passed).map(i => `${day} ${i.id}: ${i.detail}`);

// The first `n` bills are paid on their due dates, exactly what they ask.
function paidOnTime(loan, n = 24) {
  const l = { ...loan, deposits: [] }, interest = [];
  for (const { dueDate } of see(l, l.startDate).bills.slice(0, n)) {
    const bill = see(l, dueDate).bills.find(b => b.dueDate === dueDate);
    interest.push(bill.scheduledInterestCents);
    l.deposits.push(pay(dueDate, bill.remainingDueCents));
  }
  return { loan: l, interest, paid: l.deposits.reduce((sum, p) => sum + p.amountCents, 0) };
}

for (const billingModel of MODELS) {
  test(`${billingModel}: 15 days up to the 15th, 15 days up to the 31st`, () => {
    const { interest } = paidOnTime({ ...LOAN, billingModel });
    // January 15: 15 days on 10,000.00. January 31: 15 days on 9,606.79 (10,000.00 + 50.00 - 443.21). February 15: 15 days on 9,211.61.
    assert.deepEqual(interest.slice(0, 3).map(usd), ['$50.00', '$48.03', '$46.06']);
  });
  test(`${billingModel}: the loan costs $636.94 of interest, as with THIRTY_360`, () => {
    for (const convention of ['THIRTY_360', 'THIRTY_360_US']) assert.equal(usd(paidOnTime({ ...LOAN, billingModel, convention }).paid - 1000000), '$636.94', convention);
  });
  test(`${billingModel}: who pays on time has a loan that passes the certificate`, () => {
    const { loan } = paidOnTime({ ...LOAN, billingModel });
    assert.deepEqual(loan.deposits.flatMap(p => failed(loan, p.effectiveDate)), []);
  });
  for (const dueDays of [[15, 31], [16, 31], [10, 31], [1, 31]])
    test(`${billingModel}, due on day ${dueDays.join(" and day ")}, a year of interest only: 12% of $10,000.00 are $1,200.00`, () => {
      assert.equal(usd(paidOnTime({ ...LOAN, billingModel, dueDays, termMonths: 48, interestOnlyPeriods: 24 }).paid), '$1200.00');
    });
  test(`${billingModel}, from any day of the year: 24 half months have 360 days`, () => {
    const wrong = [];
    for (let k = 0; k < 365; k += 5) {
      // 1% of $360,000.00: a day costs $10.00.
      const startDate = plus('2025-12-31', k), loan = { ...LOAN, billingModel, startDate, principalCents: 36000000, annualRatePct: 1, termMonths: 60, interestOnlyPeriods: 30 };
      const days = see(loan, startDate).bills.slice(1, 25).reduce((sum, b) => sum + b.scheduledInterestCents, 0) / 1000;
      if (days !== 360) wrong.push(`from ${startDate}: ${days} days`);
    }
    assert.deepEqual(wrong, []);
  });
}

test('the 31st costs nothing extra: the payoff on January 31 is the one of January 30', () => {
  const loan = { ...LOAN, deposits: [pay('2026-01-15', 44321)] };
  assert.equal(owed(loan, '2026-01-30'), '$9654.82'); // 9,606.79 + 15 days
  assert.equal(owed(loan, '2026-01-31'), '$9654.82');
  assert.equal(owed(loan, '2026-02-01'), '$9658.03'); // 16 days
});

test('the same payment on January 15 in a monthly loan that is due on the 31st: the same payoffs', () => {
  const { dueDays, ...rest } = LOAN, monthly = { ...rest, paymentFrequency: 'MONTHLY', termMonths: 12 }, deposits = [pay('2026-01-15', 44321)];
  for (const day of ['2026-01-15', '2026-01-30', '2026-01-31', '2026-02-01']) assert.equal(owed({ ...LOAN, deposits }, day), owed({ ...monthly, deposits }, day), day);
});

// Handed over on any day, also on a due date: the next system goes on as the loan in one piece.
const handedOver = (loan, day) => {
  const s = see(loan, day).closingSnapshot;
  return { ...loan, startDate: day, opening: s, principalCents: s.principalCents, termMonths: s.paymentsLeft, contractPaymentCents: s.regularPaymentCents, deposits: loan.deposits.filter(p => p.effectiveDate > day) };
};
for (const [what, more] of [['due on the 15th and the 31st', {}], ['due on the 16th and the 31st', { dueDays: undefined }], ['monthly, due on the 31st', { dueDays: undefined, paymentFrequency: 'MONTHLY', termMonths: 12 }]]) for (const billingModel of MODELS)
  test(`${billingModel}, ${what}: handed over on every day from January 2 to April 30`, () => {
    const { loan } = paidOnTime(JSON.parse(JSON.stringify({ ...LOAN, ...more, billingModel })), 10), wrong = [];
    for (let day = '2026-01-02'; day <= '2026-04-30'; day = plus(day, 1)) {
      const next = handedOver(loan, day);
      for (const due of loan.deposits.map(p => p.effectiveDate).filter(d => d > day).slice(0, 2)) {
        const [a, b] = [next, loan].map(l => see(l, due).summary.payoffQuoteCents);
        if (Math.abs(a - b) > 1) wrong.push(`handed over on ${day}: ${usd(a)} on ${due}, in one piece ${usd(b)}`);
      }
    }
    assert.deepEqual(wrong, []);
  });

// A later change doesn't touch how the 31st counts: until the next due dates the payoffs are the ones of THIRTY_360.
const CHANGES = {
  'April 15 moved to April 20': { type: 'DUE_DATE', dueDate: '2026-04-15', newDueDate: '2026-04-20' },
  'March 31 skipped': { type: 'SKIP', dueDate: '2026-03-31', interest: 'NEXT_PAYMENTS' },
  'three more payments': { type: 'TERM', addPayments: 3, payment: 'RECALCULATE' },
  '9% from now on': { type: 'RATE', annualRatePct: 9, payment: 'RECALCULATE' },
  '$1,000.00 forgiven': { type: 'FORGIVE', principalCents: 100000 },
};
for (const billingModel of MODELS) for (const [what, change] of Object.entries(CHANGES))
  test(`${billingModel}, ${what}, agreed on March 20: the 31st counts as before`, () => {
    const changes = [{ id: 'C', effectiveDate: '2026-03-20', ...change }];
    const [us, plain] = ['THIRTY_360_US', 'THIRTY_360'].map(convention => paidOnTime({ ...LOAN, billingModel, convention, changes }, 6).loan);
    for (const day of ['2026-01-31', '2026-03-19', '2026-03-30', '2026-03-31', '2026-04-10']) {
      assert.equal(owed(us, day), owed(plain, day), day);
      assert.deepEqual(failed(us, day), []);
    }
  });

// Updated for #210 / ADR 0006: month-end due dates count day 30 consistently (Jan 10 to Jan 31 is 20 days, not 21).
test('a first period that begins on another day counts to the 31st as day 30 (#210)', () => {
  assert.equal(usd(see({ ...LOAN, startDate: '2026-01-10', firstDueDate: '2026-01-31' }, '2026-01-10').bills[0].scheduledInterestCents), '$66.67'); // 20 days
});
