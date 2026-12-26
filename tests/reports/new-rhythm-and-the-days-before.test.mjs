// A new payment rhythm (FREQUENCY) after another change: A money that moved earlier in the month, B a bill that was skipped before it.
// Run:  node --test new-rhythm-and-the-days-before.test.mjs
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
const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
const pay = (day, amountCents = 88849, more) => ({ id: `${day} ${amountCents}`, effectiveDate: day, amountCents, ...more });
const paid = [pay('2026-02-01'), pay('2026-03-01')];
const rhythm = (day, paymentFrequency = 'SEMI_MONTHLY', firstDueDate = '2026-04-01') => ({ id: 'rhythm', type: 'FREQUENCY', effectiveDate: day, paymentFrequency, firstDueDate });
const skip = (day, dueDate, interest) => ({ id: 'skip', type: 'SKIP', effectiveDate: day, dueDate, interest });
const plus = (day, n) => new Date(Date.parse(day) + n * 864e5).toISOString().slice(0, 10);

// The loan as it's known on that day: only what happened up to then.
const on = (loan, day) => {
  const l = { ...loan, snapshotDate: day };
  for (const list of ['deposits', 'changes', 'interestAdjustments', 'balanceModifications']) if (l[list]) l[list] = l[list].filter(e => e.effectiveDate <= day);
  return l;
};
const see = (loan, day) => tp.evaluateServicingLoan(on(loan, day));
const owed = (loan, day) => usd(see(loan, day).summary.payoffQuoteCents);
const failed = (loan, day) => tp.certifyServicingLoan(on(loan, day)).invariants.filter(i => !i.passed).map(i => `${day} ${i.id}: ${i.detail}`);
const handedOver = (loan, day) => {
  const s = see(loan, day).closingSnapshot, later = list => (list ?? []).filter(e => e.effectiveDate > day);
  return { ...loan, startDate: day, opening: s, principalCents: s.principalCents, termMonths: s.paymentsLeft, contractPaymentCents: s.regularPaymentCents, paymentFrequency: s.paymentFrequency, deposits: later(loan.deposits), changes: later(loan.changes), interestAdjustments: later(loan.interestAdjustments), balanceModifications: later(loan.balanceModifications) };
};

// ---- A. AMORTIZED: the balance changes on March 5, and twice a month is agreed on March 10. The days before count with the balance they had. ----
const MONEY = { // what happens; payoff on April 1 and April 10, by hand
  'nothing': [{}, '$8499.29', '$8523.38'], // right today: 30 days on 8,415.14: 84.15
  '$1,000.00 forgiven': [{ first: { id: 'F', type: 'FORGIVE', effectiveDate: '2026-03-05', principalCents: 100000 } }, '$7490.62', '$7511.86'], // 4 days on 8,415.14: 11.22, 26 days on 7,415.14: 64.26
  '$1,000.00 set aside': [{ first: { id: 'A', type: 'SET_ASIDE', effectiveDate: '2026-03-05', principalCents: 100000 } }, '$8490.62', '$8511.86'], // the same, and it's still owed
  '$1,000.00 credited to principal': [{ interestAdjustmentCreditToPrincipal: true, interestAdjustments: [{ id: 'I', effectiveDate: '2026-03-05', amountCents: -100000 }] }, '$7490.72', '$7511.99'], // 11.22, then 26 days on 7,426.36: 64.36
  '$1,000.00 more lent': [{ balanceModifications: [{ id: 'M', effectiveDate: '2026-03-05', amountCents: 100000 }] }, '$9507.96', '$9534.91'], // 11.22, then 26 days on 9,415.14: 81.60
  '$1,000.00 extra principal': [{ extra: '2026-03-05' }, '$7492.30', '$7513.54'], // 9 days on 8,415.14: 25.25, then 21 days on 7,415.14: 51.91
  '$1,000.00 extra principal on February 5': [{ extra: '2026-02-05' }, '$7492.30', '$7513.54'], // the same
};
const withMoney = ({ first, extra, ...more }, change = rhythm('2026-03-10')) => ({
  ...LOAN, billingModel: 'AMORTIZED', ...more, changes: [...(first ? [first] : []), change],
  deposits: [...paid, ...(extra ? [pay(extra, 100000, { applyTo: ['PRINCIPAL'] })] : [])].sort((a, b) => (a.effectiveDate < b.effectiveDate ? -1 : 1)),
});
for (const [what, [more, april1, april10]] of Object.entries(MONEY)) {
  test(`A. AMORTIZED, ${what}, then twice a month: payoffs by hand`, () => {
    const loan = withMoney(more);
    assert.equal(owed(loan, '2026-04-01'), april1);
    assert.equal(owed(loan, '2026-04-10'), april10);
  });
  test(`A. AMORTIZED, ${what}, then twice a month: the payoff never falls by itself, and the certificate passes`, () => {
    const loan = withMoney(more), wrong = [];
    for (let day = '2026-03-06'; day <= '2026-04-14'; day = plus(day, 1)) {
      const [before, now] = [plus(day, -1), day].map(d => see(loan, d).summary.payoffQuoteCents);
      if (now < before) wrong.push(`${day}: ${usd(before)}, then ${usd(now)}`);
      wrong.push(...failed(loan, day));
    }
    assert.deepEqual(wrong, []);
  });
  test(`A. AMORTIZED, ${what}, then twice a month: handed over on any day from March 6 to March 31`, () => {
    const loan = withMoney(more), wrong = [];
    for (let day = '2026-03-06'; day <= '2026-03-31'; day = plus(day, 1)) for (const later of ['2026-04-01', '2026-04-10']) if (owed(handedOver(loan, day), later) !== owed(loan, later)) wrong.push(`handed over on ${day}: ${owed(handedOver(loan, day), later)} on ${later}, in one piece ${owed(loan, later)}`);
    assert.deepEqual(wrong, []);
  });
  test(`A. AMORTIZED, ${what}: with a new agreement (MODIFY) on the same day the loan owes the same`, () => {
    const modify = { id: 'C', type: 'MODIFY', effectiveDate: '2026-03-10', firstDueDate: '2026-04-01', payments: 10 };
    for (const day of ['2026-03-10', '2026-03-20', '2026-03-31', '2026-04-01']) {
      const now = see(withMoney(more), day).summary.payoffQuoteCents, then = see(withMoney(more, modify), day).summary.payoffQuoteCents;
      assert.ok(Math.abs(now - then) <= 1, `${day}: ${usd(now)}, with MODIFY ${usd(then)}`);
    }
  });
}

// ---- B. April is skipped, then a new rhythm from May 1. The skipped month's interest is asked once: all payments are even. ----
for (const interest of ['NEXT_BILL', 'NEXT_PAYMENTS']) for (const [day, freq] of [['2026-04-10', 'SEMI_MONTHLY'], ['2026-04-10', 'MONTHLY'], ['2026-04-10', 'BI_WEEKLY'], ['2026-04-01', 'SEMI_MONTHLY']])
  test(`B. April skipped (${interest}), ${freq} from May 1, agreed on ${day}: even payments in all three models`, () => {
    const all = MODELS.map(billingModel => {
      const { bills } = see({ ...LOAN, billingModel, deposits: paid, changes: [skip('2026-03-05', '2026-04-01', interest), rhythm(day, freq, '2026-05-01')] }, day);
      return bills.filter(b => b.dueDate >= '2026-05-01').map(b => b.totalDueCents);
    });
    const wrong = all.map((cents, i) => [MODELS[i], cents]).filter(([, cents]) => Math.abs(cents.at(-1) - cents[0]) > 50).map(([model, cents]) => `${model}: ${usd(cents[0])}, last ${usd(cents.at(-1))}`);
    assert.deepEqual(wrong, []);
    for (const cents of all) assert.ok(Math.abs(cents[0] - all[2][0]) <= 20, `${usd(cents[0])}, AMORTIZED ${usd(all[2][0])}`);
  });

// ---- A new rhythm that is the old one, with the same first due date, changes nothing. ----
const LATER = { // agreed on March 25
  'nothing else': [],
  'May skipped (WAIVED)': [skip('2026-03-25', '2026-05-01', 'WAIVED')],
  'April moved to the 10th': [{ id: 'due', type: 'DUE_DATE', effectiveDate: '2026-03-25', dueDate: '2026-04-01', newDueDate: '2026-04-10' }],
  '6% with a new payment': [{ id: 'rate', type: 'RATE', effectiveDate: '2026-03-25', annualRatePct: 6, payment: 'RECALCULATE' }],
  '$1,000.00 forgiven': [{ id: 'forgiven', type: 'FORGIVE', effectiveDate: '2026-03-25', principalCents: 100000 }],
};
for (const billingModel of MODELS) for (const [what, changes] of Object.entries(LATER)) test(`${billingModel}: monthly again from March 10, then ${what}: as without the "new" rhythm`, () => {
  const plain = { ...LOAN, billingModel, deposits: paid, changes }, again = { ...plain, changes: [rhythm('2026-03-10', 'MONTHLY'), ...changes] }, wrong = [];
  for (const day of ['2026-03-10', '2026-03-25', '2026-04-01', '2026-04-05', '2026-04-20', '2026-05-01']) if (Math.abs(see(plain, day).summary.payoffQuoteCents - see(again, day).summary.payoffQuoteCents) > 1) wrong.push(`${day}: ${owed(again, day)}, without it ${owed(plain, day)}`);
  const asks = loan => see(loan, '2026-03-25').bills.filter(b => b.dueDate > '2026-03-25').map(b => b.totalDueCents), [a, b] = [asks(plain), asks(again)];
  a.forEach((cents, i) => { if (Math.abs(cents - (b[i] ?? 0)) > 20) wrong.push(`bill ${i + 1} ${usd(b[i] ?? 0)}, without it ${usd(cents)}`); });
  assert.deepEqual(wrong, []);
});
