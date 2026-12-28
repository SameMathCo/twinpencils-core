// An agreed payment that pays the loan off before its last month leaves the last bills at $0. After the last bill with
// money due, the report, maturedBalanceCents and the certificate should agree on whether the loan has matured: either
// it has (and interest accrues on what is owed), or it has not (and nothing calls it matured). All loans made up.
// Run:  node --test amortized-after-the-last-bill-with-money-due.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

// $1,000.00 at 12% for 12 months from January 1, 2027, ACTUAL_365, due on the 1st, with an agreed payment of $130.00
// a month: 8 x $130.00, $5.41 on October 1, then $0.00 for November, December and January. The borrower pays $100.00 on
// each due date through October 1 and nothing after, so $145.41 is owed after October 1 (AMORTIZED keeps the scheduled
// interest of late bills: $143.99 of principal and $1.42 of interest).
const LOAN = { id: 'L', name: 'L', startDate: '2027-01-01', principalCents: 100_000, annualRatePct: 12, termMonths: 12,
  convention: 'ACTUAL_365', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP',
  paymentOverrides: Array.from({ length: 12 }, (_, i) => ({ period: i + 1, paymentCents: 13_000 })) };
const DUE = ['2027-02-01', '2027-03-01', '2027-04-01', '2027-05-01', '2027-06-01', '2027-07-01', '2027-08-01', '2027-09-01', '2027-10-01'];
const deposits = DUE.map((d, i) => ({ id: `P${i}`, effectiveDate: d, amountCents: 10_000 }));
const on = (snapshotDate, billingModel = 'AMORTIZED') => ({ ...LOAN, billingModel, snapshotDate, deposits });
const add = (d, n) => new Date(Date.parse(`${d}T00:00Z`) + n * 864e5).toISOString().slice(0, 10);
const days = (from, to) => { const out = []; for (let d = from; d <= to; d = add(d, 1)) out.push(d); return out; };

test('control (holds today): the schedule, and $145.41 owed on October 1, 2027', () => {
  const r = tp.evaluateServicingLoan({ ...LOAN, billingModel: 'AMORTIZED', snapshotDate: '2027-01-01', deposits: [] });
  assert.deepEqual(r.bills.map((b) => b.totalDueCents), [13000, 13000, 13000, 13000, 13000, 13000, 13000, 13000, 541, 0, 0, 0]);
  const s = tp.evaluateServicingLoan(on('2027-10-01')).summary;
  assert.equal(s.payoffQuoteCents, 14541);
  assert.equal(s.remainingPrincipalCents, 14399);
});

test('AMORTIZED: the certificate passes on every day from October 2, 2027 to January 15, 2028', () => {
  const failed = days('2027-10-02', '2028-01-15').filter((d) => tp.certifyServicingLoan(on(d)).status !== 'CERTIFIED');
  const first = failed[0] && tp.certifyServicingLoan(on(failed[0])).invariants.filter((q) => q.passed === false).map((q) => q.detail).join(' | ');
  assert.deepEqual(failed.slice(0, 3), [], `fails on ${failed.length} of 106 days; ${failed[0]}: ${first}`);
});

test('AMORTIZED: a balance the report calls matured earns interest', () => {
  // Either answer passes: interest from October 2 (the loan matured after its last bill with money due), or
  // maturedBalanceCents 0 until January 1, 2028 (the loan matures on the term's last due date).
  const oct = tp.evaluateServicingLoan(on('2027-10-02')), dec = tp.evaluateServicingLoan(on('2027-12-31'));
  if (oct.highlights.maturedBalanceCents > 0) {
    assert.ok(dec.summary.payoffQuoteCents > oct.summary.payoffQuoteCents,
      `matured ${oct.highlights.maturedBalanceCents} on October 2; payoff ${oct.summary.payoffQuoteCents} then and ${dec.summary.payoffQuoteCents} on December 31`);
  }
});

for (const model of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
  test(`${model}: with nothing paid, a matured balance does not drop to $0.00 for a day and come back`, () => {
    const m = days('2027-10-02', '2028-01-15').map((d) => [d, tp.evaluateServicingLoan(on(d, model)).highlights.maturedBalanceCents]);
    const gaps = m.filter(([, v], i) => i > 0 && i < m.length - 1 && v === 0 && m[i - 1][1] > 0 && m[i + 1][1] > 0).map(([d]) => d);
    assert.deepEqual(gaps, [], `maturedBalanceCents is 0 on ${gaps.join(', ')} and above 0 the days around it`);
  });
}
