// AMORTIZED: two new agreements (MODIFY) in the same month. The numbers are right, and the certificate has to say so.
// Run:  node --test two-agreements-in-one-month.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = c => (c < 0 ? '-$' : '$') + (Math.abs(c) / 100).toFixed(2);
// $10,000.00 at 12% from January 1, 12 payments of $888.49. February and March are paid on time: $8,415.14 is left.
const LOAN = {
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1000000, annualRatePct: 12, termMonths: 12, contractPaymentCents: 88849,
  billingModel: 'AMORTIZED', convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO',
};
const pay = (day, amountCents = 88849, more) => ({ id: `${day} ${amountCents}`, effectiveDate: day, amountCents, ...more });
const extra = (day, amountCents) => pay(day, amountCents, { applyTo: ['PRINCIPAL'] });
const agreed = (day, more) => ({ id: `agreed ${day}`, type: 'MODIFY', effectiveDate: day, firstDueDate: '2026-04-01', payments: 10, ...more });
const forgiven = (day, principalCents) => ({ id: `forgiven ${day}`, type: 'FORGIVE', effectiveDate: day, principalCents });
const paid = [pay('2026-02-01'), pay('2026-03-01')];

// The loan as it's known on that day.
const on = (loan, day) => ({ ...loan, snapshotDate: day, deposits: loan.deposits.filter(e => e.effectiveDate <= day), changes: loan.changes.filter(e => e.effectiveDate <= day) });
const owed = (loan, day) => usd(tp.evaluateServicingLoan(on(loan, day)).summary.payoffQuoteCents);
const failed = (loan, day) => tp.certifyServicingLoan(on(loan, day)).invariants.filter(i => !i.passed).map(i => `${day} ${i.id}: ${i.detail}`);

// 1. By hand, 30 days a month.
const BY_HAND = [
  ['the interest is added to principal on March 10, a plain agreement on March 16', { deposits: paid, changes: [agreed('2026-03-10', { unpaidInterest: 'ADD_TO_PRINCIPAL' }), agreed('2026-03-16')] }, {
    '2026-03-10': '$8440.39', // 8,415.14 + 9 days: 25.25
    '2026-03-16': '$8457.27', // + 6 days on 8,440.39: 16.88
    '2026-03-20': '$8468.52', // + 4 days: 11.25
    '2026-04-01': '$8499.47', // + 15 days from March 16: 42.20
    '2026-04-20': '$8547.67',
  }],
  ['the interest is forgiven on March 10, a plain agreement on March 16', { deposits: paid, changes: [agreed('2026-03-10', { unpaidInterest: 'FORGIVE' }), agreed('2026-03-16')] }, {
    '2026-03-10': '$8415.14',
    '2026-03-16': '$8431.97', // 6 days: 16.83
    '2026-04-01': '$8474.05', // 15 more: 42.08
    '2026-04-20': '$8522.11',
  }],
  ['$500.00 is forgiven on March 1, the due date, and a plain agreement comes on March 10', { deposits: paid, changes: [forgiven('2026-03-01', 50000), agreed('2026-03-10')] }, {
    '2026-03-10': '$7938.89', // 7,915.14 + 9 days: 23.75
    '2026-04-01': '$7994.30', // 21 more: 55.41
  }],
  ['$500.00 extra principal on February 10, plain agreements on March 10 and March 16', { deposits: [paid[0], extra('2026-02-10', 50000), paid[1]], changes: [agreed('2026-03-10'), agreed('2026-03-16')] }, {
    '2026-03-10': '$7940.39', // 7,915.14 + 9 days on 8,415.14: 25.25
    '2026-03-16': '$7956.22', // + 6 days on 7,915.14: 15.83
    '2026-04-01': '$7995.80', // + 15 days from March 16: 39.58
  }],
];
for (const [what, more, right] of BY_HAND) test(`by hand: ${what}`, () => {
  const loan = { ...LOAN, ...more };
  for (const [day, sum] of Object.entries(right)) assert.equal(owed(loan, day), sum, `payoff on ${day}`);
  assert.deepEqual(['2026-03-10', '2026-03-16', '2026-03-20', '2026-04-01', '2026-04-20'].flatMap(day => failed(loan, day)), []);
});

// 2. Two agreements, all day counts and all rules for the unpaid interest. Until the next due date the loan owes the same as with daily interest.
const DAYS = ['2026-03-10', '2026-03-12', '2026-03-16', '2026-03-22', '2026-03-31', '2026-04-01', '2026-04-20'];
const RULES = ['KEEP', 'ADD_TO_PRINCIPAL', 'FORGIVE'];
for (const convention of ['THIRTY_360', 'THIRTY_360_US', 'ACTUAL_365', 'ACTUAL_360']) for (const first of RULES) for (const then of RULES)
  test(`${convention}: ${first} on March 10, ${then} on March 16`, () => {
    const loan = { ...LOAN, convention, deposits: paid, changes: [agreed('2026-03-10', { unpaidInterest: first }), agreed('2026-03-16', { unpaidInterest: then })] };
    for (const day of DAYS.slice(0, -1)) {
      const now = tp.evaluateServicingLoan(on(loan, day)).summary.payoffQuoteCents, daily = tp.evaluateServicingLoan({ ...on(loan, day), billingModel: 'DAILY_SIMPLE_INTEREST' }).summary.payoffQuoteCents;
      assert.ok(Math.abs(now - daily) <= 3, `${day}: ${usd(now)}, with daily interest ${usd(daily)}`);
    }
    assert.deepEqual(DAYS.flatMap(day => failed(loan, day)), []);
  });

// 3. Three agreements with a new rate, and money paid before or between them, or forgiven on the due date.
const MONEY = {
  'nothing more': {},
  '$500.00 extra principal on February 10': { deposits: [paid[0], extra('2026-02-10', 50000), paid[1]] },
  '$500.00 extra principal on March 12': { deposits: [...paid, extra('2026-03-12', 50000)] },
  '$100.00 of the next bill on March 12': { deposits: [...paid, pay('2026-03-12', 10000)] },
  '$500.00 forgiven on March 1': { changes: [forgiven('2026-03-01', 50000)] },
};
for (const [money, more] of Object.entries(MONEY)) for (const [a, b, c] of [['KEEP', 'KEEP', 'KEEP'], ['ADD_TO_PRINCIPAL', 'KEEP', 'KEEP'], ['KEEP', 'ADD_TO_PRINCIPAL', 'KEEP'], ['FORGIVE', 'KEEP', 'ADD_TO_PRINCIPAL'], ['KEEP', 'FORGIVE', 'KEEP']])
  test(`three agreements (${a}, ${b}, ${c}), 9% from the second one, ${money}`, () => {
    const loan = { ...LOAN, deposits: more.deposits ?? paid, changes: [...(more.changes ?? []), agreed('2026-03-10', { unpaidInterest: a }), agreed('2026-03-16', { unpaidInterest: b, annualRatePct: 9 }), agreed('2026-03-22', { unpaidInterest: c })] };
    assert.deepEqual(DAYS.flatMap(day => failed(loan, day)), []);
  });

// 4. Keep: a wrong number still has to fail. One agreement passes today.
test('keep: one agreement in the month passes', () => {
  for (const unpaidInterest of RULES) assert.deepEqual(DAYS.flatMap(day => failed({ ...LOAN, deposits: paid, changes: [agreed('2026-03-10', { unpaidInterest })] }, day)), []);
});
