// An advance (or principal taken off) on a loan without `contractPaymentCents`: the library works out a new payment. It must be level over
// the payments that are left, and it must stay: after a hand-over, after what is agreed later, and for bills that were already sent.
// Run:  node --test advance-and-the-new-payment.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = c => (c < 0 ? '-$' : '$') + (Math.abs(c) / 100).toFixed(2);
const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
const LOAN = { // 12% a year is 1% a month
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1000000, annualRatePct: 12, termMonths: 12,
  convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO',
};
const level = (dollars, payments) => usd(Math.round(dollars * 100 * 0.01 / (1 - 1.01 ** -payments))); // the textbook payment at 1% a month
const advance = (day, dollars = 1000, more = {}) => ({ id: 'A', effectiveDate: day, amountCents: dollars * 100, ...more });
const see = (loan, snapshotDate) => tp.evaluateServicingLoan({ ...loan, snapshotDate });
const due = r => r.bills.map(b => usd(b.totalDueCents));
const certified = (loan, day) => assert.equal(tp.certifyServicingLoan({ ...loan, snapshotDate: day }).status, 'CERTIFIED', `certificate on ${day}`);
// Pays every bill on its due date, exactly as asked.
const payAsAsked = (loan, until) => {
  const deposits = [];
  for (const day of see(loan, loan.startDate).bills.map(b => b.dueDate).filter(d => d <= until)) {
    const amountCents = see({ ...loan, deposits }, day).bills.find(b => b.dueDate === day).remainingDueCents;
    if (amountCents) deposits.push({ id: 'P' + day, effectiveDate: day, amountCents });
  }
  return { ...loan, deposits };
};

// 1. Interest-only months. By hand: $11,000.00 over the nine payments after them is $1,284.14 (with $1,000.00 less: $1,050.66).
for (const billingModel of MODELS) for (const day of ['2026-01-10', '2026-02-10', '2026-03-10']) for (const dollars of [1000, -1000]) {
  test(`${billingModel}, 3 interest-only months, ${usd(dollars * 100)} on ${day}: nine payments of ${level(10000 + dollars, 9)}`, () => {
    const loan = { ...LOAN, billingModel, interestOnlyPeriods: 3, balanceModifications: [advance(day, dollars)] };
    const bills = see(loan, '2026-03-15').bills.slice(3);
    assert.deepEqual(bills.slice(0, 8).map(b => usd(b.totalDueCents)), Array(8).fill(level(10000 + dollars, 9)));
    assert.ok(Math.abs(bills[8].totalDueCents - bills[7].totalDueCents) <= 10, `the last bill asks ${usd(bills[8].totalDueCents)}`);
    certified(loan, '2026-03-15');
  });
}
// The library's own payment table says the same when the advance is planned.
for (const billingModel of MODELS) test(`${billingModel}, 3 interest-only months, advance planned for February 10: the bills ask what \`tila.paymentSchedule\` says`, () => {
  const r = see({ ...LOAN, billingModel, interestOnlyPeriods: 3, balanceModifications: [advance('2026-02-10', 1000, { plannedAtOrigination: true })] }, '2026-02-15');
  assert.deepEqual(due(r).slice(3), r.tila.paymentSchedule.map(p => usd(p.paymentAmountCents)).slice(3));
});

// 2. A skipped month asks for nothing, so it is not one of the payments. By hand: April is skipped and free, eleven payments are left.
for (const billingModel of MODELS) test(`${billingModel}, April skipped, advance on February 10: the payments are $984.94, not $907.28`, () => {
  const loan = payAsAsked({ ...LOAN, billingModel, balanceModifications: [advance('2026-02-10')], changes: [{ id: 'S', type: 'SKIP', effectiveDate: '2026-02-05', dueDate: '2026-04-01', interest: 'WAIVED' }] }, '2026-02-15');
  const bills = due(see(loan, '2026-02-15'));
  assert.deepEqual(bills.slice(1, 5), ['$984.94', '$0.00', '$984.94', '$984.94']);
  assert.ok(Number(bills.at(-1).slice(1)) < 990, `the last bill asks ${bills.at(-1)}`);
});

// 3. The next system asks the same, whether it gets the payment as `contractPaymentCents` or reads it from `opening`.
for (const billingModel of MODELS) for (const [what, more] of [['advance', {}], ['$1,000.00 taken off', { balanceModifications: [advance('2026-02-10', -1000)] }], ['advance in interest-only months', { interestOnlyPeriods: 3 }]]) {
  for (const day of ['2026-02-15', '2026-03-20', '2026-04-10']) for (const given of [true, false]) test(`${billingModel}, ${what}, handed over on ${day}${given ? '' : ', payment only in opening'}: the same bills`, () => {
    const one = payAsAsked({ ...LOAN, billingModel, balanceModifications: [advance('2026-02-10')], ...more }, day);
    const s = see(one, day).closingSnapshot;
    const next = { ...LOAN, billingModel, startDate: day, opening: s, principalCents: s.principalCents, termMonths: s.paymentsLeft, ...(given ? { contractPaymentCents: s.regularPaymentCents } : {}) };
    const left = r => r.bills.filter(b => b.dueDate > day).map(b => `${b.dueDate} ${usd(b.totalDueCents)}`);
    assert.deepEqual(left(see(next, day)), left(see(one, day)));
    certified(next, day);
  });
}
// Something else that changes the bills in the month of the advance: the hand-over counts the advance once.
for (const [what, more, last] of [['a new rate', { type: 'RATE', annualRatePct: 6, payment: 'RECALCULATE' }, '$958.35'], ['$100.00 forgiven', { type: 'FORGIVE', principalCents: 10000 }, '$1889.76']]) {
  test(`AMORTIZED, payment agreed, advance on February 10, ${what} on February 15, handed over on February 20: the last bill stays ${last}`, () => {
    const one = payAsAsked({ ...LOAN, billingModel: 'AMORTIZED', contractPaymentCents: 88849, balanceModifications: [advance('2026-02-10')], changes: [{ id: 'C', effectiveDate: '2026-02-15', ...more }] }, '2026-02-20');
    const s = see(one, '2026-02-20').closingSnapshot;
    assert.equal(usd(s.scheduledPrincipalCents), usd(s.principalCents));
    const next = { ...LOAN, billingModel: 'AMORTIZED', annualRatePct: s.annualRatePct ?? 12, startDate: '2026-02-20', opening: s, principalCents: s.principalCents, termMonths: s.paymentsLeft, contractPaymentCents: s.regularPaymentCents };
    assert.equal(due(see(one, '2026-02-20')).at(-1), last);
    assert.equal(due(see(next, '2026-02-20')).at(-1), last);
  });
}

// 4. What is agreed later keeps the payment. The bills of March and April were paid as asked: $984.94.
const LATER = {
  '$500.00 forgiven': { type: 'FORGIVE', principalCents: 50000 },
  'June skipped, interest at the end': { type: 'SKIP', dueDate: '2026-06-01', interest: 'AT_END' },
  'June skipped, interest in the next payments': { type: 'SKIP', dueDate: '2026-06-01', interest: 'NEXT_PAYMENTS' },
  'three more payments, same payment': { type: 'TERM', addPayments: 3, payment: 'KEEP' },
  '$500.00 set aside': { type: 'SET_ASIDE', principalCents: 50000 },
  '$10.00 of interest added to principal': { type: 'ADD_TO_PRINCIPAL', interestCents: 1000 },
  'a re-age with nothing missed': { type: 'RE_AGE' },
};
for (const billingModel of MODELS) for (const [what, change] of Object.entries(LATER)) test(`${billingModel}, advance on February 10, ${what} on April 10: March, April and May stay $984.94`, () => {
  const loan = { ...payAsAsked({ ...LOAN, billingModel, balanceModifications: [advance('2026-02-10')] }, '2026-04-10'), changes: [{ id: 'C', effectiveDate: '2026-04-10', ...change }] };
  assert.deepEqual(due(see(loan, '2026-04-10')).slice(1, 4), ['$984.94', '$984.94', '$984.94']);
  certified(loan, '2026-04-10');
});
// By hand: after the April payment $8,434.00 is left. Twelve payments at 1% a month: $749.35 (MONTHLY charged the advance for all of February).
for (const billingModel of MODELS) test(`${billingModel}, advance on February 10, three more payments and a new payment on April 10: about $749.35, and the paid bills stay`, () => {
  const loan = { ...payAsAsked({ ...LOAN, billingModel, balanceModifications: [advance('2026-02-10')] }, '2026-04-10'), changes: [{ id: 'C', type: 'TERM', effectiveDate: '2026-04-10', addPayments: 3, payment: 'RECALCULATE' }] };
  const bills = see(loan, '2026-04-10').bills;
  assert.deepEqual(bills.slice(1, 3).map(b => usd(b.totalDueCents)), ['$984.94', '$984.94']);
  for (const b of bills.slice(3)) assert.ok(Math.abs(b.totalDueCents - 74935) <= 35, `${b.dueDate} asks ${usd(b.totalDueCents)}`);
});

// 5. Who paid as asked is not late, whatever is agreed later. Counted by actual days, a due date moved later changed the March and April bills.
for (const billingModel of ['DAILY_SIMPLE_INTEREST', 'AMORTIZED']) for (const newDueDate of ['2026-06-10', '2026-06-15']) test(`${billingModel}, actual days, advance on February 10, June bill moved to ${newDueDate}: nothing is past due on April 20`, () => {
  const loan = { ...payAsAsked({ ...LOAN, billingModel, convention: 'ACTUAL_365', balanceModifications: [advance('2026-02-10')] }, '2026-04-10'), changes: [{ id: 'C', type: 'DUE_DATE', effectiveDate: '2026-04-10', dueDate: '2026-06-01', newDueDate }] };
  const r = see(loan, '2026-04-20');
  assert.equal(`${r.highlights.daysPastDue} days, ${usd(r.summary.totalPastDueCents)}`, '0 days, $0.00');
});

// 6. What was right stays: a plain advance, and a loan with an agreed payment (the last bill takes the advance).
for (const billingModel of MODELS) test(`${billingModel}: a plain advance, and an agreed payment, ask what they asked before`, () => {
  const plain = due(see(payAsAsked({ ...LOAN, billingModel, balanceModifications: [advance('2026-02-10')] }, '2026-02-15'), '2026-02-15'));
  assert.deepEqual([plain[1], plain[10], plain[11]], ['$984.94', '$984.94', billingModel === 'MONTHLY_ON_BALANCE' ? '$984.96' : '$981.63']);
  const agreed = due(see(payAsAsked({ ...LOAN, billingModel, contractPaymentCents: 88849, balanceModifications: [advance('2026-02-10')] }, '2026-02-15'), '2026-02-15'));
  assert.deepEqual([agreed[1], agreed[10], agreed[11]], ['$888.49', '$888.49', billingModel === 'MONTHLY_ON_BALANCE' ? '$2004.14' : '$2000.82']);
});
