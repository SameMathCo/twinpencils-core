// MONTHLY_ON_BALANCE with THIRTY_360 or THIRTY_360_US, paid every week or every two weeks: a payment made twice by
// mistake on a due date, the second one sent back two days later (deposits[].refunds, CASH_REFUND).
// For two days the balance is lower by the second payment, so the borrower saves two days of interest on it, and never
// pays more than if they had paid once.
// ADR 0007 gives a split whole period its day share of 1/periodsPerYear for ACTUAL_365, ACTUAL_ACTUAL, ACTUAL_360 and
// THIRTY_ACTUAL, and says "ACTUAL_ACTUAL_ICMA, THIRTY_360, and THIRTY_360_US already satisfy this property on whole
// months". True for a month (30/360 = 1/12) and a half month (15/360 = 1/24); not for two weeks (14/360 instead of 1/26)
// or a week (7/360 instead of 1/52), 1.1% more. 0.17.0 counts the split two weeks as 2/360 + 12/360 = 14/360, so on the
// loan found below the refunded payment COSTS $0.56, and every two weeks from the start it saves $0.30 instead of $1.63.
// Run:  node --test refunded-payment-every-two-weeks.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const plus = (d, n) => new Date(Date.parse(d) + n * 864e5).toISOString().slice(0, 10);
const seen = (loan, day) => tp.evaluateServicingLoan({ ...loan, snapshotDate: day });
// Pay every bill as asked on its due date, up to `until`.
function payAsAsked(loan, until) {
  const paid = [], now = d => seen({ ...loan, deposits: paid.filter(p => p.effectiveDate <= d) }, d);
  let day = loan.startDate, rep = now(day);
  for (let k = 0; k < 60; k++) {
    const next = rep.bills.find(b => b.dueDate > day);
    if (!next || next.dueDate > until) break;
    day = next.dueDate;
    const asks = now(day).bills.find(b => b.dueDate === day)?.remainingDueCents ?? 0;
    if (asks > 0) paid.push({ id: `P${k}`, effectiveDate: day, amountCents: asks });
    rep = now(plus(day, 1));
  }
  return paid;
}
// Payoff on `day` with the payment of `due` made twice and the second sent back two days later, minus the payoff without it.
function twice(loan, due, day) {
  const once = payAsAsked(loan, plus(day, -1)), bill = once.find(p => p.effectiveDate === due);
  const withIt = [...once, { ...bill, id: 'again', refunds: [{ id: 'R', effectiveDate: plus(due, 2), amountCents: bill.amountCents }] }]
    .sort((a, b) => (a.effectiveDate < b.effectiveDate ? -1 : 1));
  return { amount: bill.amountCents, diff: seen({ ...loan, deposits: withIt }, day).summary.payoffQuoteCents - seen({ ...loan, deposits: once }, day).summary.payoffQuoteCents };
}
// Two days of the period's share of a year, on the payment: amount x 16.39% x 2 / (days in the period x periods a year).
const saving = (amount, periodDays, perYear) => amount * 0.1639 * 2 / (periodDays * perYear);
// Either reading of the two days is accepted: 2 of the period's days of 1/periodsPerYear (what ADR 0007 does for the
// actual conventions), or 2/360 of a year (30/360 days, if every period is counted in 30/360 days, split or not).
// Both are about $1.63 to $1.65 here; what fails is a saving that depends on whether a payment split the period.
const saves = (diff, amount, periodDays, perYear) => [saving(amount, periodDays, perYear), saving(amount, 30, 12)].some(want => Math.abs(diff + want) <= 1);
const want = (amount, periodDays, perYear) => `${saving(amount, periodDays, perYear).toFixed(2)} (2 of ${periodDays} days of 1/${perYear} of a year) or ${saving(amount, 30, 12).toFixed(2)} (2/360)`;

const BASE = { id: 'L', name: 'L', startDate: '2025-05-11', principalCents: 2590000, annualRatePct: 16.39, termMonths: 15, billingModel: 'MONTHLY_ON_BALANCE',
  convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO' };

test('found by the property test: monthly, then every two weeks from September 11, 2025; the refunded payment costs nothing', () => {
  const loan = { ...BASE, contractPaymentCents: 192130, changes: [{ type: 'FREQUENCY', id: 'c', effectiveDate: '2025-08-20', paymentFrequency: 'BI_WEEKLY', firstDueDate: '2025-09-11' }] };
  const { amount, diff } = twice(loan, '2025-09-11', '2025-10-02');
  assert.equal(amount, 95854);
  assert.ok(diff <= 0, `the payoff went up by ${diff} cents`);
  assert.ok(saves(diff, amount, 14, 26), `saved ${-diff} cents on $958.54, want ${want(amount, 14, 26)}`);
});

for (const convention of ['THIRTY_360', 'THIRTY_360_US']) {
  test(`every two weeks from the start, ${convention}: the refunded payment saves two days of interest on it`, () => {
    const loan = { ...BASE, convention, paymentFrequency: 'BI_WEEKLY' }, bills = seen({ ...loan, deposits: [] }, loan.startDate).bills;
    const { amount, diff } = twice(loan, bills[3].dueDate, bills[4].dueDate);
    assert.ok(saves(diff, amount, 14, 26), `saved ${-diff} cents, want ${want(amount, 14, 26)}`);
  });
}

test('every week from the start: the refunded payment saves two days of interest on it', () => {
  const loan = { ...BASE, paymentFrequency: 'WEEKLY' }, bills = seen({ ...loan, deposits: [] }, loan.startDate).bills;
  const { amount, diff } = twice(loan, bills[3].dueDate, bills[4].dueDate);
  assert.ok(saves(diff, amount, 7, 52), `saved ${-diff} cents, want ${want(amount, 7, 52)}`);
});

test('keep: monthly saves 2/360 of a year on the payment ($1.75)', () => {
  const { amount, diff } = twice(BASE, '2025-08-11', '2025-08-25');
  assert.equal(diff, -Math.round(saving(amount, 30, 12)));
  assert.equal(diff, -175);
});

test('keep: twice a month saves 2/360 of a year on the payment ($1.66)', () => {
  const loan = { ...BASE, paymentFrequency: 'SEMI_MONTHLY' }, bills = seen({ ...loan, deposits: [] }, loan.startDate).bills;
  const { amount, diff } = twice(loan, bills[3].dueDate, bills[4].dueDate);
  assert.equal(diff, -Math.round(saving(amount, 15, 24)));
  assert.equal(diff, -166);
});

for (const convention of ['THIRTY_360', 'THIRTY_360_US']) {
  test(`twice a month uneven [16, 31] (SEED=20270101), ${convention}: refunded double payment saves 3 days of 1/24`, () => {
    const loan = {
      id: 'L', name: 'L', startDate: '2025-08-31', principalCents: 460000, annualRatePct: 8.51, termMonths: 12,
      billingModel: 'MONTHLY_ON_BALANCE', convention, roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO',
      contractPaymentCents: 40123,
      changes: [{ type: 'FREQUENCY', id: 'c', effectiveDate: '2025-12-18', paymentFrequency: 'SEMI_MONTHLY', firstDueDate: '2025-12-31' }],
    };
    const once = payAsAsked(loan, '2026-03-17'), bill = once.find(p => p.effectiveDate === '2026-01-31');
    const withIt = [...once, { ...bill, id: 'again', refunds: [{ id: 'R', effectiveDate: '2026-02-03', amountCents: bill.amountCents }] }]
      .sort((a, b) => (a.effectiveDate < b.effectiveDate ? -1 : 1));
    const rOnce = seen({ ...loan, deposits: once }, '2026-03-17');
    const rWith = seen({ ...loan, deposits: withIt }, '2026-03-17');
    const diff = rWith.summary.payoffQuoteCents - rOnce.summary.payoffQuoteCents;
    assert.ok(diff <= 0, `payoff went up by ${diff} cents`);
    const wantSave = bill.amountCents * 0.0851 * 3 / (16 * 24);
    assert.ok(Math.abs(diff + wantSave) <= 2, `saved ${-diff} cents, want ~${wantSave.toFixed(2)}`);
  });

  test(`twice a month uneven [1, 15], ${convention}: refunded double payment saves 2 days of 1/24`, () => {
    const loan = { ...BASE, convention, paymentFrequency: 'SEMI_MONTHLY', dueDays: [1, 15] };
    const bills = seen({ ...loan, deposits: [] }, loan.startDate).bills;
    const { amount, diff } = twice(loan, bills[3].dueDate, bills[4].dueDate);
    assert.ok(diff <= 0, `payoff went up by ${diff} cents`);
    assert.ok(saves(diff, amount, 14, 24), `saved ${-diff} cents, want ${want(amount, 14, 24)}`);
  });
}
