// MONTHLY_ON_BALANCE with regularPaymentsCountFrom: 'DUE_DATE' (paying late costs no extra interest) and a RE_AGE.
//
// $10,000.00 at 12% for 12 months from 2026-01-01, THIRTY_360, FIFO, ROUND_HALF_UP. Nothing is paid. On April 10 the loan is
// re-aged, moveMissedToEnd: false. By hand:
//   January to March, each month on the balance of the schedule: 100.00 + 92.12 + 84.15 = $276.27
//   April 1 to 10, still on the schedule's balance of $7,610.80: 7,610.80 x 12% x 9 / 360 = $22.83
//   payoff on April 10: 10,000.00 + 276.27 + 22.83 = $10,299.10
//   from April 10 on nothing is late any more, and the whole $10,000.00 is owed: $3.33 a day
//
// All loans made up.  Run:  node --test re-age-when-bills-count-from-their-due-date.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';

await tp.init();

const usd = (cents) => (cents / 100).toFixed(2);
const add = (day, n) => new Date(Date.parse(day) + n * 864e5).toISOString().slice(0, 10);
const RE_AGE = (effectiveDate, more = {}) => ({ id: `A-${effectiveDate}`, type: 'RE_AGE', effectiveDate, moveMissedToEnd: false, ...more });
const LOAN = (more = {}) => ({
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel: 'MONTHLY_ON_BALANCE',
  convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', regularPaymentsCountFrom: 'DUE_DATE', changes: [RE_AGE('2026-04-10')], ...more,
});
const payoff = (loan, snapshotDate) => tp.evaluateServicingLoan({ ...loan, snapshotDate }).summary.payoffQuoteCents;
const refused = (loan, snapshotDate) => tp.certifyServicingLoan({ ...loan, snapshotDate }).invariants.filter((i) => !i.passed).map((i) => `${snapshotDate} ${i.id}`);
const PARTIAL = { 'left out': {}, WHOLE: { partialMonths: 'WHOLE' }, BY_DAYS: { partialMonths: 'BY_DAYS' }, 'WHOLE, extra BY_DAYS': { partialMonths: { periodLength: 'WHOLE', extraPrincipal: 'BY_DAYS' } } };

test('no day costs more than one day of interest on what is owed', () => {
  // 10,000.00 x 12% / 360 = 3.3333
  for (const [name, more] of Object.entries(PARTIAL)) {
    let before = payoff(LOAN(more), '2026-04-01');
    for (let day = '2026-04-02'; day <= '2026-06-30'; day = add(day, 1)) {
      const now = payoff(LOAN(more), day);
      assert.ok(now >= before && now - before <= 334, `partialMonths ${name}: $${usd(before)} on ${add(day, -1)}, $${usd(now)} on ${day}`);
      before = now;
    }
  }
});

test('the certificate accepts the loan on every day around the agreement', () => {
  for (const [name, more] of Object.entries(PARTIAL)) {
    for (const day of ['2026-04-09', '2026-04-10', '2026-04-11', '2026-04-30', '2026-05-01', '2026-05-02', '2026-06-15']) assert.deepEqual(refused(LOAN(more), day), [], `partialMonths ${name}`);
  }
});

test('the payoff by hand: $10,299.10 on April 10, then $3.33 a day until May 1', () => {
  for (const [name, more] of Object.entries(PARTIAL)) {
    for (const [day, days] of [['2026-04-10', 0], ['2026-04-11', 1], ['2026-04-30', 20], ['2026-05-01', 21]]) {
      assert.equal(usd(payoff(LOAN(more), day)), (10_299.10 + days * 10_000 * 0.12 / 360).toFixed(2), `partialMonths ${name}, ${day}`);
    }
  }
});

test('two agreements in one month: April 10 to 25 is charged once', () => {
  const loan = LOAN({ changes: [RE_AGE('2026-04-10'), RE_AGE('2026-04-25')] });
  assert.equal(usd(payoff(loan, '2026-04-25')), (10_299.10 + 15 * 10_000 * 0.12 / 360).toFixed(2));
  assert.equal(payoff(loan, '2026-04-25'), payoff(LOAN(), '2026-04-25'));
  for (const day of ['2026-04-25', '2026-05-15']) assert.deepEqual(refused(loan, day), []);
});

test('missed bills moved to the end: the certificate still knows what the emptied bills had asked', () => {
  const loan = LOAN({ startDate: '2025-11-01', changes: [RE_AGE('2026-02-16', { moveMissedToEnd: true })] });
  for (const day of ['2026-02-16', '2026-03-01', '2026-04-02']) assert.deepEqual(refused(loan, day), []);
});

test('nothing is open, and $600.00 of the May bill are paid ahead on April 19: the agreement of April 21 changes nothing', () => {
  // April costs 76.11 and is charged with that payment: 7,610.80 + 76.11 - 600.00 = $7,086.91. The rest of the May bill, $288.49,
  // costs nothing extra when it is late, so on May 6: 7,086.91 + (7,086.91 - 288.49) x 12% x 5 / 360 = $7,098.24
  const deposits = [['2026-02-01', 88_849], ['2026-03-01', 88_849], ['2026-04-01', 88_849], ['2026-04-19', 60_000]].map(([effectiveDate, amountCents], i) => ({ id: `P${i}`, effectiveDate, amountCents }));
  for (const [name, more] of Object.entries(PARTIAL)) {
    const loan = LOAN({ deposits, changes: [RE_AGE('2026-04-21')], ...more });
    assert.equal(usd(payoff(loan, '2026-05-06')), '7098.24', `partialMonths ${name}`);
    for (const day of ['2026-04-21', '2026-05-01', '2026-05-31']) {
      assert.equal(usd(payoff(loan, day)), usd(payoff({ ...loan, changes: [] }, day)), `partialMonths ${name}, ${day}`);
      assert.deepEqual(refused(loan, day), []);
    }
  }
});

test("control: up to the day before, the agreement changes nothing", () => {
  for (const day of ['2026-04-01', '2026-04-09']) assert.equal(payoff(LOAN(), day), payoff(LOAN({ changes: [] }), day), day);
});

test("control: regularPaymentsCountFrom: 'RECEIVED' (the default) never jumps", () => {
  const loan = LOAN({ regularPaymentsCountFrom: 'RECEIVED' });
  for (const day of ['2026-04-10', '2026-04-30', '2026-05-31']) assert.ok(payoff(loan, add(day, 1)) - payoff(loan, day) <= 334, day);
  assert.deepEqual(refused(loan, '2026-05-15'), []);
});
