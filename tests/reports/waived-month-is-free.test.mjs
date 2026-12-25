// The lender skips the April 1 payment and gives up that month's interest (`SKIP` with `WAIVED`). The customer pays off before April 1.
// March 1 to April 1 costs nothing, so $8,415.14 is owed on every day of it, in all three billing models.
// Run:  node --test waived-month-is-free.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = c => (c < 0 ? '-$' : '$') + (Math.abs(c) / 100).toFixed(2);
const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
const LOAN = {
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1000000, annualRatePct: 12, termMonths: 12, contractPaymentCents: 88849,
  convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO',
};
const pay = (id, day, amountCents = 88849) => ({ id, effectiveDate: day, amountCents });
const paid = [pay('F', '2026-02-01'), pay('M', '2026-03-01')]; // $10,000.00 - $788.49 - $796.37 = $8,415.14
const skip = (interest, agreed = '2026-02-20', dueDate = '2026-04-01') => ({ id: 'S', effectiveDate: agreed, type: 'SKIP', dueDate, interest });
const see = (loan, snapshotDate) => tp.evaluateServicingLoan({ ...LOAN, deposits: paid, ...loan, snapshotDate });
const owed = (loan, day) => see(loan, day).summary.payoffQuoteCents;
const day = (from, n) => new Date(Date.parse(from) + n * 864e5).toISOString().slice(0, 10);

for (const billingModel of MODELS) {
  test(`${billingModel}: $8,415.14 is owed on every day from March 1 to April 1`, () => {
    const loan = { billingModel, changes: [skip('WAIVED')] }, days = Array.from({ length: 32 }, (_, n) => day('2026-03-01', n));
    const off = days.map(d => [d, owed(loan, d)]).filter(([, c]) => c !== 841514);
    assert.equal(off.length, 0, off.length && `${off.length} days are off, for example ${usd(off.at(-1)[1])} on ${off.at(-1)[0]}`);
    for (const d of days) assert.equal(tp.certifyServicingLoan({ ...LOAN, deposits: paid, ...loan, snapshotDate: d }).status, 'CERTIFIED', d);
  });
  test(`${billingModel}: whoever pays $8,415.14 on March 20 has paid the loan off`, () => {
    const loan = { billingModel, changes: [skip('WAIVED')], deposits: [...paid, pay('X', '2026-03-20', 841514)] };
    for (const d of ['2026-03-20', '2026-04-20']) assert.equal(usd(owed(loan, d)), '$0.00', d);
    assert.equal(tp.certifyServicingLoan({ ...LOAN, ...loan, snapshotDate: '2026-04-20' }).status, 'CERTIFIED');
  });
  test(`${billingModel}: a skip agreed on March 10 gives up the days before it too`, () => assert.equal(usd(owed({ billingModel, changes: [skip('WAIVED', '2026-03-10')] }, '2026-03-20')), '$8415.14'));
  test(`${billingModel}: from April 1 on, interest runs again`, () => assert.equal(usd(owed({ billingModel, changes: [skip('WAIVED')] }, '2026-04-11')), '$8443.19')); // 10 days at $2.805
  test(`${billingModel}: May skipped too, June 1 is the next bill`, () => assert.equal(usd(owed({ billingModel, changes: [skip('WAIVED'), { ...skip('WAIVED', '2026-02-20', '2026-05-01'), id: 'S2' }] }, '2026-04-20')), '$8415.14'));
  // A new agreement on March 12 replaces the skip. The days before it stay free, from that day on interest runs again ($2.805 a day).
  test(`${billingModel}: a new agreement on March 12 ends the free month`, () => {
    const loan = { billingModel, changes: [skip('WAIVED'), { id: 'N', effectiveDate: '2026-03-12', type: 'MODIFY', firstDueDate: '2026-04-15', payments: 10 }] };
    assert.deepEqual(['2026-03-11', '2026-03-12', '2026-03-20', '2026-04-15'].map(d => usd(owed(loan, d))), ['$8415.14', '$8415.14', '$8437.58', '$8507.71']);
    assert.equal(tp.certifyServicingLoan({ ...LOAN, deposits: paid, ...loan, snapshotDate: '2026-03-20' }).status, 'CERTIFIED');
  });
  // The loan is handed over in the middle of the month (`closingSnapshot` as `opening`), with the skip.
  test(`${billingModel}: handed over on March 15`, () => {
    const s = see({ billingModel, changes: [skip('WAIVED')] }, '2026-03-15').closingSnapshot;
    const next = { ...LOAN, billingModel, startDate: '2026-03-15', opening: s, principalCents: s.principalCents, termMonths: s.paymentsLeft, contractPaymentCents: s.regularPaymentCents, deposits: [], changes: [skip('WAIVED', '2026-03-15')] };
    const got = ['2026-03-15', '2026-03-31', '2026-04-01'].map(d => usd(tp.evaluateServicingLoan({ ...next, snapshotDate: d }).summary.payoffQuoteCents));
    assert.deepEqual(got, ['$8415.14', '$8415.14', '$8415.14']);
    for (const d of ['2026-03-15', '2026-03-31', '2026-04-01', '2026-05-20']) assert.equal(tp.certifyServicingLoan({ ...next, snapshotDate: d }).status, 'CERTIFIED', d);
  });
  // Only `WAIVED` gives the interest up. With the other three the month costs $84.15, one day less on March 31.
  for (const interest of ['NEXT_PAYMENTS', 'NEXT_BILL', 'AT_END']) test(`${billingModel}, ${interest}: the interest is only moved`, () => assert.equal(usd(owed({ billingModel, changes: [skip(interest)] }, '2026-03-31')), '$8496.49'));
}
