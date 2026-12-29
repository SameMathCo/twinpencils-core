// AMORTIZED: the bills ended early, all principal is past due and late fees are owed next to it. Paying what is past due pays the fees first,
// so a little principal is left, and it bears interest by the day until the next due date. The bill of that date has to ask for that interest.
// $10,000.00 at 12% for 12 months from January 1, 2026, THIRTY_360, agreed payment $1,200.00: nine bills (February 1 to October 1), then $0.00.
// All loans made up.  Run:  node --test the-later-bill-when-all-principal-is-past-due.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = (c) => `$${(c / 100).toFixed(2)}`;
const DUE = ['2026-02-01', '2026-03-01', '2026-04-01', '2026-05-01', '2026-06-01', '2026-07-01', '2026-08-01', '2026-09-01', '2026-10-01', '2026-11-01', '2026-12-01', '2027-01-01'];
const RULE = { graceDays: 10, calculation: { mode: 'FLAT_CENTS', flatCents: 2_500 }, applyToLoan: true };
const LOAN = (onTime, more = {}) => ({ id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, contractPaymentCents: 120_000, billingModel: 'AMORTIZED',
  convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', deposits: DUE.slice(0, onTime).map((effectiveDate, i) => ({ id: `P${i + 1}`, effectiveDate, amountCents: 120_000 })), ...more });
const run = (loan, snapshotDate) => tp.evaluateServicingLoan({ ...loan, snapshotDate });
const open = (report) => report.bills.filter((b) => b.remainingDueCents > 0);
/** Every open bill paid as it is listed on `day`: the overdue ones in one payment that day, each later one on its due date. */
function paidAsListed(loan, day) {
  const bills = open(run(loan, day)), overdue = bills.filter((b) => b.dueDate < day).reduce((sum, b) => sum + b.remainingDueCents, 0), later = bills.filter((b) => b.dueDate >= day);
  const deposits = [...loan.deposits, ...(overdue ? [{ id: 'OVERDUE', effectiveDate: day, amountCents: overdue }] : []), ...later.map((b, i) => ({ id: `LATER${i + 1}`, effectiveDate: b.dueDate, amountCents: b.remainingDueCents }))];
  const s = run({ ...loan, deposits }, later.at(-1)?.dueDate ?? day).summary;
  return `${usd(s.payoffQuoteCents)} owed, ${usd(s.unallocatedOverpaymentCents)} left over`;
}
function certified(loan, snapshotDate) {
  const c = tp.certifyServicingLoan({ ...loan, snapshotDate });
  assert.equal(c.status, 'CERTIFIED', `${snapshotDate}: ${c.invariants.filter((x) => !x.passed).map((x) => x.detail).join(' ')}`);
}

test('five payments on time, then nothing, four late fees of $25.00: on December 15 the bill of January 1 is $100.53', () => {
  const loan = LOAN(5, { lateFeeRule: RULE }), r = run(loan, '2026-12-15'), later = open(r).at(-1);
  assert.equal(`${usd(r.summary.payoffQuoteCents)} owed, ${usd(r.summary.totalPastDueCents)} past due, ${usd(r.summary.unpaidFeesCents)} of fees`, '$4594.63 owed, $4494.63 past due, $100.00 of fees');
  assert.equal(`${later.dueDate} ${usd(later.remainingDueCents)}`, '2027-01-01 $100.53'); // $100.00 at 12% for the 16 days from December 15 on
  assert.equal(paidAsListed(loan, '2026-12-15'), '$0.00 owed, $0.00 left over');
  certified(loan, '2026-12-15');
});

test('$18,400.00 at 29.99%, a payment change to $2,555.99, then nothing: on November 12 the bill of December 5 is $890.61', () => {
  const loan = LOAN(0, { startDate: '2025-01-05', principalCents: 1_840_000, annualRatePct: 29.99, contractPaymentCents: 170_399, changes: [{ type: 'PAYMENT', id: 'C', effectiveDate: '2025-03-06', paymentCents: 255_599, firstDueDate: '2025-04-05' }],
    lateFeeRule: { graceDays: 10, calculation: { mode: 'PERCENT_OF_UNPAID', rateBps: 500 }, applyToLoan: true }, deposits: ['2025-02-05', '2025-03-05'].map((effectiveDate, i) => ({ id: `P${i + 1}`, effectiveDate, amountCents: 170_399 })) });
  const later = open(run(loan, '2025-11-12')).at(-1);
  assert.equal(`${later.dueDate} ${usd(later.remainingDueCents)}`, '2025-12-05 $890.61');
  assert.equal(paidAsListed(loan, '2025-11-12'), '$0.00 owed, $0.00 left over');
  certified(loan, '2025-11-12');
});

const DATED = { fees: [{ id: 'F', effectiveDate: '2026-10-12', amountCents: 10_000, kind: 'OTHER' }] };
for (const onTime of [3, 5, 7]) for (const annualRatePct of [6, 12, 24]) for (const [name, what] of [['late fees by the rule', { lateFeeRule: RULE }], ['one fee of $100.00', DATED]]) {
  test(`${onTime} payments on time at ${annualRatePct}%, ${name}: paying the listed bills closes the loan, seen on five days in November and December`, () => {
    const loan = LOAN(onTime, { annualRatePct, ...what });
    for (const day of ['2026-11-05', '2026-11-20', '2026-12-04', '2026-12-15', '2026-12-31']) { assert.equal(paidAsListed(loan, day), '$0.00 owed, $0.00 left over', day); if (what.lateFeeRule) certified(loan, day); }
  });
}

// These pass on 0.24.0 too and have to stay as they are.
test('past due is less than the principal, so the payment is an ordinary one and what it leaves bears no interest until the due date', () => {
  const loan = LOAN(0, { startDate: '2027-01-19', principalCents: 100_000, termMonths: 6, convention: 'ACTUAL_365', contractPaymentCents: 25_726, lateFeeRule: { graceDays: 5, calculation: { mode: 'FLAT_CENTS', flatCents: 1_500 }, applyToLoan: true },
    deposits: [{ id: 'P', effectiveDate: '2027-06-19', amountCents: 25_726 }] });
  assert.equal(usd(open(run(loan, '2027-06-20')).at(-1).remainingDueCents), '$60.00'); assert.equal(paidAsListed(loan, '2027-06-20'), '$0.00 owed, $0.00 left over'); certified(loan, '2027-06-20');
});
test('no fees: the overdue bills hold all there is, and no later bill asks for anything', () => {
  const loan = LOAN(5); assert.deepEqual(open(run(loan, '2026-12-15')).map((b) => b.dueDate), ['2026-07-01', '2026-08-01', '2026-09-01', '2026-10-01']); certified(loan, '2026-12-15');
});
