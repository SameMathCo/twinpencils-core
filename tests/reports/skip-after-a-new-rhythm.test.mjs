// A new payment rhythm (FREQUENCY) or a new agreement (MODIFY), then its first bill is skipped.
// Run:  node --test skip-after-a-new-rhythm.test.mjs          one model: --test-name-pattern=AMORTIZED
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

// The loan as it's known on that day: only what happened up to then.
const on = (loan, day) => {
  const l = { ...loan, snapshotDate: day };
  for (const list of ['deposits', 'changes', 'interestAdjustments', 'balanceModifications']) if (l[list]) l[list] = l[list].filter(e => e.effectiveDate <= day);
  return l;
};
const see = (loan, day) => tp.evaluateServicingLoan(on(loan, day));
const owed = (loan, day) => usd(see(loan, day).summary.payoffQuoteCents);
const handedOver = (loan, day) => {
  const s = see(loan, day).closingSnapshot, later = list => (list ?? []).filter(e => e.effectiveDate > day);
  return { ...loan, startDate: day, opening: s, principalCents: s.principalCents, termMonths: s.paymentsLeft, contractPaymentCents: s.regularPaymentCents, paymentFrequency: s.paymentFrequency, deposits: later(loan.deposits), changes: later(loan.changes), interestAdjustments: later(loan.interestAdjustments), balanceModifications: later(loan.balanceModifications) };
};

// ---- A new rhythm on March 10, then the first bill (April 1) is skipped on March 25. The bill asks for the whole of March, so the skip takes off the whole of March. ----
for (const freq of ['SEMI_MONTHLY', 'MONTHLY']) for (const billingModel of MODELS) {
  const loan = interest => ({ ...LOAN, billingModel, deposits: paid, changes: [rhythm('2026-03-10', freq), skip('2026-03-25', '2026-04-01', interest)] });
  test(`${billingModel}: ${freq} from April 1, then April 1 is skipped (WAIVED): March is free`, () => {
    for (const day of ['2026-03-25', '2026-03-31', '2026-04-01']) assert.equal(owed(loan('WAIVED'), day), '$8415.14', day);
  });
  test(`${billingModel}: ${freq} from April 1, then April 1 is skipped (NEXT_BILL): the next bill has all of March's interest`, () => {
    const next = freq === 'MONTHLY' ? '2026-05-01' : '2026-04-16', without = { ...LOAN, billingModel, deposits: paid, changes: [rhythm('2026-03-10', freq)] };
    const more = see(loan('NEXT_BILL'), '2026-03-25').bills.find(b => b.dueDate === next).totalDueCents - see(without, '2026-03-25').bills.find(b => b.dueDate === next).totalDueCents;
    assert.ok(Math.abs(more - 8415) <= 1, `${usd(more)} more than without the skip, should be $84.15`);
  });
}

// The same skip after a hand-over on March 20, also when the agreement was a MODIFY: the next system asks for the same next bill.
const AGREED = { 'twice a month': rhythm('2026-03-10'), 'monthly again': rhythm('2026-03-10', 'MONTHLY'), 'a new agreement (MODIFY)': { id: 'C', type: 'MODIFY', effectiveDate: '2026-03-10', firstDueDate: '2026-04-01', payments: 10 } };
for (const [what, change] of Object.entries(AGREED)) for (const billingModel of MODELS) test(`${billingModel}: ${what}, handed over on March 20, then April 1 is skipped (NEXT_BILL)`, () => {
  const loan = { ...LOAN, billingModel, deposits: paid, changes: [change, skip('2026-03-25', '2026-04-01', 'NEXT_BILL')] };
  const next = l => see(l, '2026-03-25').bills.find(b => b.dueDate > '2026-04-01').totalDueCents, [one, second] = [next(loan), next(handedOver(loan, '2026-03-20'))];
  assert.ok(Math.abs(one - second) <= 2, `next bill ${usd(second)}, in one piece ${usd(one)}`);
});

// ---- A new rhythm that is the old one, with the same first due date, changes nothing. ----
const LATER = { // agreed on March 25
  'April skipped (WAIVED)': [skip('2026-03-25', '2026-04-01', 'WAIVED')],
  'April skipped (NEXT_BILL)': [skip('2026-03-25', '2026-04-01', 'NEXT_BILL')],
  'April skipped (NEXT_PAYMENTS)': [skip('2026-03-25', '2026-04-01', 'NEXT_PAYMENTS')],
  'April skipped (AT_END)': [skip('2026-03-25', '2026-04-01', 'AT_END')],
};
for (const billingModel of MODELS) for (const [what, changes] of Object.entries(LATER)) test(`${billingModel}: monthly again from March 10, then ${what}: as without the "new" rhythm`, () => {
  const plain = { ...LOAN, billingModel, deposits: paid, changes }, again = { ...plain, changes: [rhythm('2026-03-10', 'MONTHLY'), ...changes] }, wrong = [];
  for (const day of ['2026-03-10', '2026-03-25', '2026-04-01', '2026-04-05', '2026-04-20', '2026-05-01']) if (Math.abs(see(plain, day).summary.payoffQuoteCents - see(again, day).summary.payoffQuoteCents) > 1) wrong.push(`${day}: ${owed(again, day)}, without it ${owed(plain, day)}`);
  const asks = loan => see(loan, '2026-03-25').bills.filter(b => b.dueDate > '2026-03-25').map(b => b.totalDueCents), [a, b] = [asks(plain), asks(again)];
  a.forEach((cents, i) => { if (Math.abs(cents - (b[i] ?? 0)) > 20) wrong.push(`bill ${i + 1} ${usd(b[i] ?? 0)}, without it ${usd(cents)}`); });
  assert.deepEqual(wrong, []);
});
