// Running list 8: smaller things in 0.15.1, one or more tests for each number of the list.
// Run:  node --test running-list-8.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = c => (c < 0 ? '-$' : '$') + (Math.abs(c) / 100).toFixed(2);
// $10,000.00 at 12% from January 1, 12 payments of $888.49. February and March are paid on time: $8,415.14 is left. A month has 30 days.
const LOAN = {
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1000000, annualRatePct: 12, termMonths: 12, contractPaymentCents: 88849,
  convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO',
};
const [DAILY, MONTHLY, AMORTIZED] = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'], MODELS = [DAILY, MONTHLY, AMORTIZED];
const pay = (day, amountCents = 88849, more) => ({ id: `${day} ${amountCents}`, effectiveDate: day, amountCents, ...more });
const paid = [pay('2026-02-01'), pay('2026-03-01')];
const plus = (day, n) => new Date(Date.parse(day) + n * 864e5).toISOString().slice(0, 10);

// The loan as it's known on that day: only what happened up to then.
const on = (loan, day) => {
  const l = { ...loan, snapshotDate: day };
  for (const list of ['deposits', 'changes', 'interestAdjustments', 'fees']) if (l[list]) l[list] = l[list].filter(e => e.effectiveDate <= day);
  return l;
};
const see = (loan, day) => tp.evaluateServicingLoan(on(loan, day));
const owed = (loan, day) => usd(see(loan, day).summary.payoffQuoteCents);
const failed = (loan, day) => tp.certifyServicingLoan(on(loan, day)).invariants.filter(i => !i.passed).map(i => `${day} ${i.id}: ${i.detail}`);
const handedOver = (loan, day) => {
  const { interestOnlyPeriods, ...rest } = loan, s = see(loan, day).closingSnapshot, later = list => (list ?? []).filter(e => e.effectiveDate > day);
  const next = { ...rest, startDate: day, opening: s, principalCents: s.principalCents, termMonths: s.paymentsLeft, contractPaymentCents: s.regularPaymentCents };
  for (const list of ['deposits', 'changes', 'interestAdjustments', 'fees']) if (loan[list]) next[list] = later(loan[list]);
  if (s.paymentFrequency) next.paymentFrequency = s.paymentFrequency;
  return next;
};

// ---- 1. Interest only and paid ahead, then handed over: May asks for two months, and who pays what the loan asked for is late ----
test('1. DAILY: interest-only bills paid ahead, handed over on April 15: May 1 asks for one month', () => {
  const loan = { ...LOAN, billingModel: DAILY, interestOnlyPeriods: 5, deposits: [pay('2026-02-01', 10000), pay('2026-02-20', 10000), pay('2026-03-01', 10000)] };
  const may = l => see(l, '2026-04-20').bills.find(b => b.dueDate === '2026-05-01'), next = handedOver(loan, '2026-04-15');
  assert.equal(usd(may(loan).remainingDueCents), '$97.86');
  assert.equal(usd(may(next).remainingDueCents), '$97.86');
  const later = see({ ...next, deposits: [pay('2026-05-01', 9786)] }, '2026-05-20');
  assert.equal(`${later.highlights.daysPastDue} days late, ${usd(later.summary.totalPastDueCents)}`, '0 days late, $0.00');
});

// ---- 2. A moved due date and money set aside, handed over before the moved due date: the days before the set-aside lose their balance ----
test('2. MONTHLY: April 1 moved to April 15, $500.00 set aside on March 20, handed over', () => {
  const loan = { ...LOAN, billingModel: MONTHLY, deposits: paid, changes: [
    { id: 'due', type: 'DUE_DATE', effectiveDate: '2026-03-05', dueDate: '2026-04-01', newDueDate: '2026-04-15' }, { id: 'aside', type: 'SET_ASIDE', effectiveDate: '2026-03-20', principalCents: 50000 }] };
  assert.equal(owed(loan, '2026-04-01'), '$8497.46'); // 19 days on 8,415.14: 53.30, 11 days on 7,915.14: 29.02
  for (const day of ['2026-03-20', '2026-03-25', '2026-04-01']) assert.equal(owed(handedOver(loan, day), '2026-04-01'), '$8497.46', `handed over on ${day}`);
});

// ---- 3. Money set aside is due with the last bill, also after a hand-over ----
for (const billingModel of MODELS) test(`3. ${billingModel}: $500.00 set aside, then 14 payments of $800.00, handed over on March 20: the $500.00 stay at the end`, () => {
  const loan = { ...LOAN, billingModel, deposits: paid, changes: [
    { id: 'aside', type: 'SET_ASIDE', effectiveDate: '2026-03-05', principalCents: 50000 }, { id: 'new', type: 'MODIFY', effectiveDate: '2026-03-10', firstDueDate: '2026-04-01', payments: 14, paymentCents: 80000 }] };
  const last = l => see(l, '2026-03-20').bills.filter(b => b.dueDate >= '2027-02-01').map(b => `${b.dueDate.slice(0, 7)} ${usd(b.totalDueCents)}`);
  assert.deepEqual(last(handedOver(loan, '2026-03-20')), last(loan));
});

// ---- 4. An interest credit, then the month is waived: a hand-over between the two loses the credit ----
test('4. DAILY: $50.00 credit on March 5, April waived on March 20, handed over in between', () => {
  const loan = { ...LOAN, billingModel: DAILY, deposits: paid, interestAdjustments: [{ id: 'credit', effectiveDate: '2026-03-05', amountCents: -5000 }], changes: [{ id: 'skip', type: 'SKIP', effectiveDate: '2026-03-20', dueDate: '2026-04-01', interest: 'WAIVED' }] };
  assert.equal(owed(loan, '2026-04-01'), '$8365.14'); // March is free, and 50.00 off
  assert.deepEqual(['2026-03-05', '2026-03-10', '2026-03-19'].map(day => `${day} ${owed(handedOver(loan, day), '2026-04-01')}`), ['2026-03-05 $8365.14', '2026-03-10 $8365.14', '2026-03-19 $8365.14']);
});

// ---- 5. Bills on the 29th, 30th or 31st, then every two weeks: after a hand-over March has 28 or 32 days ----
for (const day of ['29', '30', '31']) for (const billingModel of MODELS) test(`5. ${billingModel}: due on the ${day}., every two weeks from March 10, handed over: March has 30 days`, () => {
  const loan = { ...LOAN, billingModel, startDate: `2025-12-${day}`, deposits: [pay(`2026-01-${day}`), pay('2026-02-28')], changes: [{ id: 'rhythm', type: 'FREQUENCY', effectiveDate: '2026-03-10', paymentFrequency: 'BI_WEEKLY', firstDueDate: `2026-03-${day}` }] };
  for (const back of ['2026-03-10', '2026-03-20', '2026-03-27']) {
    const cents = see(handedOver(loan, back), `2026-03-${day}`).summary.payoffQuoteCents;
    assert.ok(Math.abs(cents - 849929) <= 1, `handed over on ${back}: ${usd(cents)} on March ${day}, should be $8499.29`); // 30 days on 8,415.14: 84.15
  }
});

// ---- 6. A second payment goes back while the bill waits for its moved due date: the payoff rises by what goes back ----
test('6. MONTHLY: April 1 moved to April 15, a second payment from March 1 goes back between April 2 and 14', () => {
  const second = pay('2026-03-01', 88849, { id: 'second' }), wrong = [];
  const loan = more => ({ ...LOAN, billingModel: MONTHLY, deposits: [...paid, { ...second, ...more }], changes: [{ id: 'due', type: 'DUE_DATE', effectiveDate: '2026-03-10', dueDate: '2026-04-01', newDueDate: '2026-04-15', dueDay: 15 }] });
  for (let day = '2026-03-11'; day <= '2026-04-15'; day = plus(day, 1)) {
    const rise = see(loan({ refunds: [{ id: 'back', effectiveDate: day, amountCents: 88849 }] }), day).summary.payoffQuoteCents - see(loan(), day).summary.payoffQuoteCents;
    if (Math.abs(rise - 88849) > 2) wrong.push(`${day}: ${usd(rise)}`);
  }
  assert.deepEqual(wrong, []);
});

// ---- 7. Two agreements on the same day: the certificate rejects a loan whose payoff is right ----
for (const [first, second] of [['KEEP', 'FORGIVE'], ['FORGIVE', 'KEEP'], ['FORGIVE', 'ADD_TO_PRINCIPAL']]) for (const billingModel of MODELS) test(`7. ${billingModel}: MODIFY with ${first} and MODIFY with ${second} on the same day: the certificate passes`, () => {
  const modify = (id, unpaidInterest) => ({ id, type: 'MODIFY', effectiveDate: '2026-03-10', firstDueDate: '2026-04-01', payments: 10, unpaidInterest });
  const loan = { ...LOAN, billingModel, deposits: paid, changes: [modify('first', first), modify('second', second)] };
  assert.equal(owed(loan, '2026-03-10'), '$8415.14'); // the interest of March 1 to 10 is forgiven
  assert.deepEqual(failed(loan, '2026-03-10'), []);
});

// ---- 8. Set aside, new agreement, late fee: the bills as listed leave 34 cents, and the certificate fails ----
test('8. MONTHLY: $300.00 set aside, a new agreement, a late fee: the bills pay the loan off', () => {
  const loan = { ...LOAN, billingModel: MONTHLY, deposits: paid, fees: [{ id: 'fee', effectiveDate: '2026-03-16', amountCents: 1500, kind: 'LATE' }], changes: [
    { id: 'aside', type: 'SET_ASIDE', effectiveDate: '2026-03-05', principalCents: 30000 }, { id: 'new', type: 'MODIFY', effectiveDate: '2026-03-06', firstDueDate: '2026-04-01', payments: 16, paymentCents: 67028 }] };
  assert.deepEqual(failed(loan, '2026-03-16'), []);
});

// ---- 9. THIRTY_360_US: a plain loan, paid on time, handed over on any day ----
test('9. DAILY, THIRTY_360_US: a plain loan handed over on any day until April 8: the certificate passes', () => {
  const plain = { ...LOAN, billingModel: DAILY, convention: 'THIRTY_360_US', startDate: '2025-12-10', deposits: [] }, wrong = [];
  for (const due of ['2026-01-10', '2026-02-10', '2026-03-10']) plain.deposits.push(pay(due, see(plain, due).bills.find(b => b.dueDate === due).remainingDueCents));
  for (let day = '2025-12-11'; day <= '2026-04-08'; day = plus(day, 1)) wrong.push(...failed(handedOver(plain, day), day));
  assert.equal(wrong.length, 0, `${wrong.length} of 119 days fail, the first: ${wrong[0]}`);
});

// ---- 10. Paid on the 15th and the 31st: a new agreement keeps these due days ----
for (const [first, days] of [['2026-03-31', ['03-31', '04-15', '04-30', '05-15', '05-31']], ['2026-04-15', ['04-15', '04-30', '05-15', '05-31', '06-15']]]) test(`10. Paid on the 15th and the 31st, a new agreement from ${first}: still the 15th and the 31st`, () => {
  const loan = { ...LOAN, billingModel: DAILY, startDate: '2025-12-31', termMonths: 24, contractPaymentCents: 44321, paymentFrequency: 'SEMI_MONTHLY', dueDays: [15, 31], deposits: ['2026-01-15', '2026-01-31', '2026-02-15', '2026-02-28', '2026-03-15'].map(day => pay(day, 44321)), changes: [{ id: 'new', type: 'MODIFY', effectiveDate: '2026-03-20', firstDueDate: first, payments: 20 }] };
  assert.deepEqual(see(loan, '2026-03-20').bills.filter(b => b.dueDate >= first).slice(0, 5).map(b => b.dueDate.slice(5)), days);
});

// ---- 11. THIRTY_360_US: from February 28 to March 31 are 30 days ----
for (const billingModel of MODELS) for (const change of [{ type: 'MODIFY', payments: 10 }, { type: 'FREQUENCY', paymentFrequency: 'MONTHLY' }]) test(`11. ${billingModel}, THIRTY_360_US, due on the 31st: ${change.type} agreed on February 28 from March 31: 30 days of interest`, () => {
  const loan = { ...LOAN, billingModel, convention: 'THIRTY_360_US', startDate: '2025-12-31', deposits: [pay('2026-01-31'), pay('2026-02-28')], changes: [{ id: 'new', effectiveDate: '2026-02-28', firstDueDate: '2026-03-31', ...change }] };
  assert.equal(owed(loan, '2026-03-31'), '$8499.29'); // 30 days on 8,415.14: 84.15
});
