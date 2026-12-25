// A customer pays twice by mistake on March 1. On March 10 a new agreement (`MODIFY`) starts. After that the second payment goes back.
// The interest of the days before the agreement (March 1 to 10) stays owed: a refund doesn't make it disappear.
// Run:  node --test refund-after-a-new-agreement.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = c => (c < 0 ? '-$' : '$') + (Math.abs(c) / 100).toFixed(2);
const BY_DAY = ['MONTHLY_ON_BALANCE', 'DAILY_SIMPLE_INTEREST']; // both charge interest on the balance; on this loan (30-day months) they cost the same
const LOAN = {
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1000000, annualRatePct: 12, termMonths: 12, contractPaymentCents: 88849,
  convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO',
};
const pay = (id, day, amountCents = 88849, more = {}) => ({ id, effectiveDate: day, amountCents, ...more });
const back = (day, amountCents = 88849) => ({ refunds: [{ id: 'B' + day, effectiveDate: day, amountCents }] });
const onTime = [pay('F', '2026-02-01'), pay('M', '2026-03-01')]; // $8,415.14 is left on March 1, $7,526.65 with the second payment
const MODIFY = { id: 'C', type: 'MODIFY', effectiveDate: '2026-03-10', firstDueDate: '2026-04-01', payments: 10 };
const see = (loan, snapshotDate) => tp.evaluateServicingLoan({ ...loan, snapshotDate });
const owed = (loan, day) => see(loan, day).summary.payoffQuoteCents;
const passes = (loan, day) => { const c = tp.certifyServicingLoan({ ...loan, snapshotDate: day }); assert.equal(c.status, 'CERTIFIED', c.invariants.filter(i => !i.passed).map(i => i.id + ' ' + i.detail).join('; ')); };

// 1. By hand. $7,526.65 at 12% is $2.50888 a day: 9 days to the agreement are $22.58, then 1, 10 or 20 days to the refund are $2.51, $25.09 or $50.18.
//    The refund puts $888.49 back: $8,415.14 plus that interest is owed.
const AGREED = {
  'no agreement': [[]],
  'MODIFY': [[MODIFY]],
  'FREQUENCY, twice a month': [[{ id: 'C', type: 'FREQUENCY', effectiveDate: '2026-03-10', paymentFrequency: 'SEMI_MONTHLY', firstDueDate: '2026-04-01' }]],
};
for (const billingModel of BY_DAY) for (const [name, [changes]] of Object.entries(AGREED)) for (const [day, interest] of [['2026-03-11', 2258 + 251], ['2026-03-20', 2258 + 2509], ['2026-03-30', 2258 + 5018]])
  test(`${billingModel}, ${name}, second payment back on ${day}: ${usd(841514 + interest)} is owed`, () => {
    const got = owed({ ...LOAN, billingModel, changes, deposits: [...onTime, pay('X', '2026-03-01', 88849, back(day))] }, day);
    assert.ok(Math.abs(got - 841514 - interest) <= 1, `${usd(got)}, ${usd(got - 841514 - interest)} off`);
  });

// 2. No amount written by hand: on the day a payment goes back, the payoff rises by exactly that amount, whether that is before or after the next bills are due.
const TERMS = {
  'no agreement': [],
  'MODIFY, same terms': [MODIFY],
  'MODIFY, new rate 6%': [{ ...MODIFY, annualRatePct: 6 }],
  'MODIFY, unpaid interest to principal': [{ ...MODIFY, unpaidInterest: 'ADD_TO_PRINCIPAL' }],
  'MODIFY, unpaid interest forgiven': [{ ...MODIFY, unpaidInterest: 'FORGIVE' }],
  'MODIFY, $500.00 set aside': [{ ...MODIFY, setAsideCents: 50000 }],
  'MODIFY, first payment on April 15': [{ ...MODIFY, firstDueDate: '2026-04-15' }],
  'MODIFY, first payment on May 1': [{ ...MODIFY, firstDueDate: '2026-05-01' }],
  'MODIFY, payment of $500.00': [{ id: 'C', type: 'MODIFY', effectiveDate: '2026-03-10', firstDueDate: '2026-04-01', paymentCents: 50000 }],
  'MODIFY on March 10 and on March 16': [MODIFY, { ...MODIFY, id: 'D', effectiveDate: '2026-03-16', annualRatePct: 6 }],
  'MODIFY on March 10 and on April 10': [MODIFY, { ...MODIFY, id: 'D', effectiveDate: '2026-04-10', firstDueDate: '2026-05-01', payments: 9 }],
  'FREQUENCY, monthly from April 15': [{ id: 'C', type: 'FREQUENCY', effectiveDate: '2026-03-10', paymentFrequency: 'MONTHLY', firstDueDate: '2026-04-15' }],
  'FREQUENCY, twice a month': AGREED['FREQUENCY, twice a month'][0],
};
const DAYS = ['2026-03-11', '2026-03-20', '2026-03-31', '2026-04-01', '2026-04-14', '2026-04-20', '2026-05-01', '2026-05-15', '2026-06-20'];
for (const billingModel of BY_DAY) for (const [name, changes] of Object.entries(TERMS)) test(`${billingModel}, ${name}: a refund raises the payoff by what goes back`, () => {
  const off = [];
  for (const day of DAYS) for (const amount of [88849, 30000]) {
    const loan = { ...LOAN, billingModel, changes: changes.filter(c => c.effectiveDate <= day) };
    const kept = owed({ ...loan, deposits: [...onTime, pay('X', '2026-03-01')] }, day), given = owed({ ...loan, deposits: [...onTime, pay('X', '2026-03-01', 88849, back(day, amount))] }, day);
    if (Math.abs(given - kept - amount) > 2) off.push(`${usd(amount)} back on ${day}: ${usd(kept)} before, ${usd(given)} after, ${usd(given - kept - amount)} off`);
  }
  assert.equal(off.length, 0, off.slice(0, 3).join('; '));
});

// 3. The two models cost the same here, day by day and over the whole loan, when every bill is paid as shown.
const twice = pay('X', '2026-03-01', 88849, back('2026-03-20'));
const STORY = {
  'agreement, then the refund': [[MODIFY], [...onTime, twice]],
  'two agreements, then the refund': [[MODIFY, { ...MODIFY, id: 'D', effectiveDate: '2026-03-16', annualRatePct: 6 }], [...onTime, twice]],
  'agreement, refund, agreement': [[MODIFY, { ...MODIFY, id: 'D', effectiveDate: '2026-03-25', annualRatePct: 6 }], [...onTime, twice]],
  'given back in two parts': [[MODIFY], [...onTime, pay('X', '2026-03-01', 88849, { refunds: [...back('2026-03-14', 40000).refunds, ...back('2026-03-20', 48849).refunds] })]],
  'refund after the first new bill': [[MODIFY], [...onTime, pay('X', '2026-03-01', 88849, back('2026-04-20'))]],
};
for (const [name, [changes, deposits]] of Object.entries(STORY)) test(`${name}: both models cost the same`, () => {
  const total = {};
  for (const billingModel of BY_DAY) {
    const loan = { ...LOAN, billingModel, changes, deposits: [...deposits] };
    for (let i = 0; i < 24; i++) { // the customer pays each open bill on its due date
      const r = see(loan, '2026-05-01'), b = r.bills.find(q => q.remainingDueCents > 0); if (!b) break;
      loan.deposits = [...loan.deposits, pay('P' + i, b.dueDate, b.remainingDueCents)].sort((a, c) => a.effectiveDate < c.effectiveDate ? -1 : 1);
      if (see(loan, b.dueDate).summary.payoffQuoteCents <= 0) break;
    }
    const last = loan.deposits.at(-1).effectiveDate, r = see(loan, last > '2026-05-01' ? last : '2026-05-01');
    assert.equal(r.summary.payoffQuoteCents, 0, `${billingModel}: paid as shown, ${usd(r.summary.payoffQuoteCents)} left`);
    total[billingModel] = r.summary.totalPaidInterestCents;
  }
  const [m, d] = BY_DAY.map(q => total[q]);
  assert.ok(Math.abs(m - d) <= 10, `the whole loan costs ${usd(m)} interest with MONTHLY_ON_BALANCE, ${usd(d)} with DAILY_SIMPLE_INTEREST`);
});

// 4. The certificate accepts the right result.
for (const billingModel of BY_DAY) test(`${billingModel}: the certificate passes`, () => {
  for (const [changes, deposits] of Object.values(STORY)) for (const day of ['2026-03-31', '2026-05-15']) passes({ ...LOAN, billingModel, changes, deposits }, day);
});
