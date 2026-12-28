// certifyServicingLoan must not certify a loan that paying its listed bills leaves open. CALCULATION_SPEC line 141:
// "paying every listed open bill on its due date (or snapshotDate if past due) closes the loan at exact $0.00 owed and
// $0.00 extra overpayment, verified unconditionally in certifyServicingLoan". 0.19.0 runs that replay only while some
// open bill is due on or after snapshotDate. When every open bill is past due it records
// "INV_SCHEDULE_CONSERVATION:open_bills_closure_replay(last_open_due_before_snapshot)" in skippedChecks and certifies.
// All loans made up.  Run:  node --test the-certificate-checks-what-the-listed-bills-leave.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = (c) => `$${(c / 100).toFixed(2)}`;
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
    owed: e.summary.payoffQuoteCents, extra: e.summary.unallocatedOverpaymentCents - r.summary.unallocatedOverpaymentCents };
}
function certifiesOnlyWhatCloses(input) {
  const x = payTheListedBills(input);
  const c = tp.certifyServicingLoan(input);
  const skipped = (c.skippedChecks || []).filter((s) => s.includes('open_bills')).join(', ') || 'none';
  assert.ok(x.owed === 0 && x.extra === 0 ? true : c.status !== 'CERTIFIED',
    `${c.status} (open-bills check skipped: ${skipped}), but paying the listed bills (${x.listed}) leaves ${usd(x.owed)} owed and ${usd(x.extra)} extra`);
  return { x, c };
}

// $1,000.00 at 12% for 12 months from January 1, 2027, ACTUAL_365, due on the 1st, agreed payment $130.00, so the
// schedule is 8 x $130.00, $5.41 on October 1, then $0.00 bills. $100.00 is paid on each due date through October 1,
// 2027, and nothing after.
const DUE = ['2027-02-01', '2027-03-01', '2027-04-01', '2027-05-01', '2027-06-01', '2027-07-01', '2027-08-01', '2027-09-01', '2027-10-01'];
const SHORT = (billingModel, snapshotDate) => ({ id: 'L', name: 'L', startDate: '2027-01-01', principalCents: 100_000, annualRatePct: 12,
  termMonths: 12, billingModel, convention: 'ACTUAL_365', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP',
  paymentOverrides: Array.from({ length: 12 }, (_, i) => ({ period: i + 1, paymentCents: 13_000 })), snapshotDate,
  deposits: DUE.map((d, i) => ({ id: `P${i}`, effectiveDate: d, amountCents: 10_000 })) });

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

test('control (holds today): seen November 20, 2026, with the December 9 bill still ahead, the check runs, passes and the bills close the loan', () => {
  const { x, c } = certifiesOnlyWhatCloses(DSI('2026-11-20'));
  assert.deepEqual([c.status, x.owed, x.extra], ['CERTIFIED', 0, 0]);
});
for (const model of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE']) {
  for (const [seen, label] of [['2027-10-15', 'October 15'], ['2027-11-15', 'November 15'], ['2027-12-15', 'December 15']]) {
    test(`${model}, $100.00 paid on each due date: seen ${label}, 2027, the certificate does not pass a loan its listed bills leave open`,
      () => certifiesOnlyWhatCloses(SHORT(model, seen)));
  }
}
for (const [seen, label] of [['2026-12-10', 'December 10, 2026'], ['2026-12-29', 'December 29, 2026'], ['2027-01-07', 'January 7, 2027']]) {
  test(`DAILY_SIMPLE_INTEREST, WITHIN_BILLING_PERIOD: seen ${label}, the certificate does not pass a loan its listed bills leave open`,
    () => certifiesOnlyWhatCloses(DSI(seen)));
}
