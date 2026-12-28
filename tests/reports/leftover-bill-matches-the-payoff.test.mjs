// Whatever bill carries the principal that a schedule ending before its term leaves over (#243), paying the listed bills
// must close the loan at exactly $0.00 with nothing extra: "paying every listed open bill on its due date (or
// snapshotDate if past due) closes the loan at exact $0.00 owed and $0.00 extra overpayment" (CALCULATION_SPEC). These
// cases fail on 0.19.0 (the leftover is on no bill) and on the patch first posted in #243 (its bill is 1 or 2 cents
// off). All loans made up.  Run:  node --test leftover-bill-matches-the-payoff.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = (c) => `$${(c / 100).toFixed(2)}`;
const add = (d, n) => new Date(Date.parse(`${d}T00:00Z`) + n * 864e5).toISOString().slice(0, 10);
// Pay every bill with money left as listed (past due ones on the day seen, the rest on their due dates), then look on
// the last of those days: what is still owed, and what was paid beyond it.
function payTheListedBills(input) {
  const r = tp.evaluateServicingLoan(input);
  const open = r.bills.filter((b) => b.remainingDueCents > 0);
  const day = (b) => (b.dueDate < input.snapshotDate ? input.snapshotDate : b.dueDate);
  const end = open.reduce((m, b) => (day(b) > m ? day(b) : m), input.snapshotDate);
  const pays = open.map((b, i) => ({ id: `LISTED${i}`, effectiveDate: day(b), amountCents: b.remainingDueCents }));
  const e = tp.evaluateServicingLoan({ ...input, snapshotDate: end, deposits: [...input.deposits, ...pays] });
  return { listed: open.map((b) => `${b.dueDate} ${usd(b.remainingDueCents)}`).join(', ') || 'no bill',
    payoff: usd(r.summary.payoffQuoteCents), owed: e.summary.payoffQuoteCents,
    extra: e.summary.unallocatedOverpaymentCents - r.summary.unallocatedOverpaymentCents };
}
const closesExactly = (input) => {
  const x = payTheListedBills(input);
  assert.deepEqual([x.owed, x.extra], [0, 0], `payoff ${x.payoff}; listed: ${x.listed}; after paying them: ${usd(x.owed)} owed, ${usd(x.extra)} extra`);
};

// $1,000.00 at 12% for 12 months from January 1, 2027, due on the 1st, agreed payment $130.00: 8 x $130.00, $5.41 on
// October 1, then $0.00 bills on November 1, December 1 and January 1, 2028. $100.00 is paid on each due date through
// October 1. On November 20 the borrower pays $156.83, which pays every bill and goes on to principal, so a little
// principal is left that no bill holds.
const DUE = ['2027-02-01', '2027-03-01', '2027-04-01', '2027-05-01', '2027-06-01', '2027-07-01', '2027-08-01', '2027-09-01', '2027-10-01'];
const MOB = (convention, snapshotDate) => ({ id: 'L', name: 'L', startDate: '2027-01-01', principalCents: 100_000, annualRatePct: 12,
  termMonths: 12, billingModel: 'MONTHLY_ON_BALANCE', convention, allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP',
  paymentOverrides: Array.from({ length: 12 }, (_, i) => ({ period: i + 1, paymentCents: 13_000 })), snapshotDate,
  deposits: [...DUE.map((d, i) => ({ id: `P${i}`, effectiveDate: d, amountCents: 10_000 })), { id: 'T', effectiveDate: '2027-11-20', amountCents: 15_683 }] });

// $6,000.00 at 9.99% for 25 months from December 9, 2024, DAILY_SIMPLE_INTEREST, ACTUAL_365, WITHIN_BILLING_PERIOD, due on
// the 9th, agreed payment $278.01, which ends the schedule on December 9, 2026, a month early. Every bill is paid on its
// due date except the last two with money due (November 9 and December 9, 2026).
function DSI(snapshotDate) {
  const loan = { id: 'L', name: 'L', startDate: '2024-12-09', principalCents: 600_000, annualRatePct: 9.99, termMonths: 25,
    billingModel: 'DAILY_SIMPLE_INTEREST', convention: 'ACTUAL_365', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP',
    interestRoundingRule: 'WITHIN_BILLING_PERIOD', paymentOverrides: Array.from({ length: 25 }, (_, i) => ({ period: i + 1, paymentCents: 27_801 })) };
  const bills = tp.evaluateServicingLoan({ ...loan, snapshotDate: loan.startDate, deposits: [] }).bills.filter((b) => b.totalDueCents > 0);
  return { ...loan, snapshotDate, deposits: bills.slice(0, -2).map((b, i) => ({ id: `P${i}`, effectiveDate: b.dueDate, amountCents: b.totalDueCents })) };
}

test('control (holds today): a bill the library wakes after a refund reopens a paid-off loan closes it exactly', () => {
  // $5,000.00 at 12%, MONTHLY_ON_BALANCE, THIRTY_360, five bills paid as billed, paid off on June 11, 2027, and $20.00
  // of that payment refunded on June 13.
  const loan = { id: 'L', name: 'L', startDate: '2027-01-01', principalCents: 500_000, annualRatePct: 12, termMonths: 12,
    billingModel: 'MONTHLY_ON_BALANCE', convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP' };
  const five = tp.evaluateServicingLoan({ ...loan, snapshotDate: '2027-01-01', deposits: [] }).bills.slice(0, 5)
    .map((b, i) => ({ id: `P${i}`, effectiveDate: b.dueDate, amountCents: b.totalDueCents }));
  const quote = tp.evaluateServicingLoan({ ...loan, snapshotDate: '2027-06-11', deposits: five }).summary.payoffQuoteCents;
  const input = { ...loan, snapshotDate: '2027-06-14', deposits: [...five,
    { id: 'OFF', effectiveDate: '2027-06-11', amountCents: quote, refunds: [{ id: 'R', effectiveDate: '2027-06-13', amountCents: 2_000 }] }] };
  assert.ok(tp.evaluateServicingLoan(input).summary.payoffQuoteCents > 0);
  closesExactly(input);
});

for (const convention of ['THIRTY_360', 'ACTUAL_365']) {
  test(`MONTHLY_ON_BALANCE, ${convention}: seen November 25, 2027, paying the listed bills closes the loan exactly`, () => closesExactly(MOB(convention, '2027-11-25')));
}
test('DAILY_SIMPLE_INTEREST, WITHIN_BILLING_PERIOD: seen December 29, 2026, paying the listed bills closes the loan exactly', () => closesExactly(DSI('2026-12-29')));
test('DAILY_SIMPLE_INTEREST, WITHIN_BILLING_PERIOD: seen January 7, 2027, paying the listed bills closes the loan exactly', () => closesExactly(DSI('2027-01-07')));
