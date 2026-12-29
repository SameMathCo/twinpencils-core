// $10,000.00 at 12% for 12 months from January 1, 2026, THIRTY_360, twelve payments of $888.49 (the last one $888.47).
// A borrower who pays $888.49 in two parts on one day has paid $888.49 that day. The loan has to look the same as after one payment.
//   1. The 90% rule (delinquencyThresholdPctBps 9000): each part is counted on its own, and the borrower is a month later. All three models.
//   2. A late fee on AMORTIZED: the fee is taken out of the bill's interest first, so the second part pays less interest and more principal.
// All loans made up.  Run:  node --test a-payment-in-two-parts.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = (c) => `$${(c / 100).toFixed(2)}`;
const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
const DUE = ['2026-02-01', '2026-03-01', '2026-04-01', '2026-05-01', '2026-06-01', '2026-07-01', '2026-08-01', '2026-09-01', '2026-10-01', '2026-11-01', '2026-12-01', '2027-01-01'];
const LOAN = (billingModel, more = {}) => ({ id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel,
  convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', earlyPaymentWindowDays: 0, deposits: [], ...more });
const FLAT = { graceDays: 10, calculation: { mode: 'FLAT_CENTS', flatCents: 1_500 }, applyToLoan: true };
const PERCENT = { graceDays: 15, calculation: { mode: 'PERCENT_OF_UNPAID', rateBps: 500 }, applyToLoan: true };

/** [day, cents, cents, ...]: what is paid on a day, in one part or in several. */
const money = (list) => list.flatMap(([effectiveDate, ...parts], i) => parts.map((amountCents, k) => ({ id: `P${i}${'abc'[k]}`, effectiveDate, amountCents })));
function seen(loan, list, snapshotDate) {
  const input = { ...loan, deposits: money(list), snapshotDate }, r = tp.evaluateServicingLoan(input), c = tp.certifyServicingLoan(input, r);
  assert.equal(c.status, 'CERTIFIED', c.invariants.filter((x) => !x.passed).map((x) => x.detail).join(' '));
  return `${usd(r.summary.payoffQuoteCents)} owed, ${usd(r.summary.totalPastDueCents)} past due, ${r.highlights.daysPastDue} days late`;
}
const is = (actual, expected, what) => assert.equal(actual, expected, `${what}: ${actual} instead of ${expected}`);
const whole = (list) => list.map(([day, ...parts]) => [day, parts.reduce((t, c) => t + c, 0)]);
/** The same money in one part and in several has to give the same loan on every one of these days. */
function same(loan, list, days) {
  for (const d of days) is(seen(loan, list, d), seen(loan, whole(list), d), `seen ${d}, in parts`);
}

// 1. Nothing is paid until April 10, then $800.00 (90.04% of a bill), and $850.00 on May 10.
const RULE = { delinquencyThresholdPctBps: 9000 };
for (const m of MODELS) {
  test(`90% rule ${m}: $800.00 and $850.00 count for two bills, 39 days late on May 10`, () => {
    const s = seen(LOAN(m, RULE), [['2026-04-10', 80_000], ['2026-05-10', 85_000]], '2026-05-10');
    is(s.split(', ').slice(1).join(', '), '$1776.98 past due, 39 days late', 'one payment a day');
  });
  test(`90% rule ${m}: the $800.00 of April 10 as $400.00 and $400.00`, () => {
    const list = [['2026-04-10', 40_000, 40_000], ['2026-05-10', 85_000]];
    is(seen(LOAN(m, RULE), list, '2026-05-10').split(', ').slice(1).join(', '), '$1776.98 past due, 39 days late', 'two parts on April 10');
    same(LOAN(m, RULE), list, ['2026-04-10', '2026-04-20', '2026-05-10', '2026-06-20']);
  });
  test(`90% rule ${m}: the $850.00 of May 10 in three parts`, () => {
    same(LOAN(m, RULE), [['2026-04-10', 80_000], ['2026-05-10', 50_000, 30_000, 5_000]], ['2026-05-10', '2026-05-20', '2026-06-20']);
  });
  test(`90% rule ${m}: $800.00 on two days stays two payments`, () => {
    const s = seen(LOAN(m, RULE), [['2026-04-10', 40_000], ['2026-04-11', 40_000], ['2026-05-10', 85_000]], '2026-05-10');
    is(s.split(', ').at(-1), '70 days late', 'one part a day');
  });
}

// 2. Nothing is paid but one $888.49 on October 20, and the bill of February has a late fee.
for (const m of MODELS) {
  for (const [name, lateFeeRule] of [['5% of what is unpaid', PERCENT], ['$15.00', FLAT]]) {
    test(`late fee of ${name} ${m}: $888.49 of October 20 as $444.25 and $444.24, or $800.00 and $88.49`, () => {
      for (const parts of [[44_425, 44_424], [80_000, 8_849], [30_000, 30_000, 28_849]]) same(LOAN(m, { lateFeeRule }), [['2026-10-20', ...parts]], ['2026-10-20', '2026-11-20', '2027-01-20', '2027-03-20']);
    });
    test(`late fee of ${name} ${m}: every payment 20 days late, in two halves`, () => {
      same(LOAN(m, { lateFeeRule }), DUE.slice(0, 10).map((d) => [`${d.slice(0, 8)}21`, 44_425, 44_424]), ['2026-06-10', '2026-12-10', '2027-01-20', '2027-03-20']);
    });
  }
}
test('late fee AMORTIZED: $10,367.28 owed on January 20, 2027, however the $888.49 is split', () => {
  for (const parts of [[88_849], [44_425, 44_424], [80_000, 8_849]]) {
    is(seen(LOAN('AMORTIZED', { lateFeeRule: PERCENT }), [['2026-10-20', ...parts]], '2027-01-20').split(',')[0], '$10367.28 owed', `paid as ${parts.map(usd).join(' + ')}`);
  }
});
