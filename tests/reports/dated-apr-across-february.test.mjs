// calculateDatedApr: two payments on the same day of two months in a row, across February.
// Regulation Z, Appendix J:
//   (b)(3)(iv): "All months shall be considered equal." and "If a series of payments (or advances) is scheduled for the
//               last day of each month, months shall be measured from the last day of the given month to the last day
//               of another month."
//   (b)(4)(i):  the unit-period is the common period that occurs most often in the transaction.
// Advanced January 1, paid February 1 and March 1: the term holds two periods of one month each, so the unit-period is a
// month. 0.17.0 reads the 28 days from February 1 to March 1 as "every four weeks" (periodsPerYear 13) and gives a
// higher APR, 0.29 points above the monthly one here, more than the 1/8 point tolerance of Regulation Z.
// Run:  node --test dated-apr-across-february.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

// $1,000.00 advanced, two payments of $520.00, one and two months later.
// By hand, monthly: 1,000 = 520 v + 520 v^2, v = (-1 + sqrt(1 + 4,000 / 520)) / 2 = 0.974137,
// i = 1 / v - 1 = 2.6550716% a month, APR = 12 i = 31.8609%.
const apr = (advance, p1, p2, more = {}) => tp.calculateDatedApr({
  advances: [{ date: advance, amountCents: 100000 }],
  payments: [{ date: p1, amountCents: 52000 }, { date: p2, amountCents: 52000 }],
  ...more,
});
const MONTHLY = 31.8609;
const SERIES = {
  'on the 1st: January 1, February 1, March 1': ['2027-01-01', '2027-02-01', '2027-03-01'],
  'on the 28th: January 28, February 28, March 28': ['2027-01-28', '2027-02-28', '2027-03-28'],
  'at month end: December 31, January 31, February 28': ['2026-12-31', '2027-01-31', '2027-02-28'],
};

for (const [name, dates] of Object.entries(SERIES)) {
  test(`${name}: monthly, 12 a year, APR 31.8609%`, () => {
    const r = apr(...dates);
    assert.equal(r.periodsPerYear, 12);
    assert.equal(r.annualPercentageRatePct, MONTHLY);
  });
}

test('it is what unitPeriod MONTHLY gives for the same dates', () => {
  for (const dates of Object.values(SERIES)) {
    assert.equal(apr(...dates).annualPercentageRatePct, apr(...dates, { unitPeriod: 'MONTHLY' }).annualPercentageRatePct, dates.join(' '));
  }
});

test('the servicing disclosure and calculateDatedApr agree on a loan of two monthly payments', () => {
  const loan = { id: 'L', name: 'L', startDate: '2027-01-01', snapshotDate: '2027-01-01', firstDueDate: '2027-02-01', principalCents: 500000, annualRatePct: 24, termMonths: 2,
    originationFeeCents: 25000, billingModel: 'DAILY_SIMPLE_INTEREST', convention: 'ACTUAL_365', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO' };
  const t = tp.evaluateServicingLoan(loan).tila;
  const payments = t.paymentSchedule.filter(p => p.paymentAmountCents > 0).map(p => ({ date: p.paymentDate, amountCents: p.paymentAmountCents }));
  const d = tp.calculateDatedApr({ advances: [{ date: loan.startDate, amountCents: t.amountFinancedCents }], payments });
  assert.equal(d.periodsPerYear, 12);
  assert.ok(Math.abs(d.annualPercentageRatePct - t.annualPercentageRatePct) < 0.0006, `${d.annualPercentageRatePct} against ${t.annualPercentageRatePct}`);
});

test('keep: the same dates in 2028, when February has 29 days, were already monthly', () => {
  const r = apr('2028-01-01', '2028-02-01', '2028-03-01');
  assert.equal(r.periodsPerYear, 12);
  assert.equal(r.annualPercentageRatePct, MONTHLY);
});

test('keep: four payments every four weeks stay every four weeks, 13 a year', () => {
  const r = tp.calculateDatedApr({ advances: [{ date: '2027-01-04', amountCents: 100000 }],
    payments: ['2027-02-01', '2027-03-01', '2027-03-29', '2027-04-26'].map(date => ({ date, amountCents: 26500 })) });
  assert.equal(r.periodsPerYear, 13);
  assert.equal(r.annualPercentageRatePct, 30.8386);
});

test('keep: two payments four weeks apart on different days of the month stay every four weeks', () => {
  const r = apr('2026-12-07', '2027-01-04', '2027-02-01');
  assert.equal(r.periodsPerYear, 13);
  assert.equal(r.annualPercentageRatePct, 34.5159);
});
