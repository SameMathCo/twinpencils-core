// MONTHLY_ON_BALANCE: the bills end before the last due date, the borrower was behind and catches up inside the early payment window of that
// last due date. The interest of the last month is charged early, some principal is still owed, and the snapshot says "0 payments left".
// $10,000.00 at 12% for 12 months from January 1, 2026, agreed payment $1,200.00: nine bills (February 1 to October 1), then $0.00.
// All loans made up.  Run:  node --test a-last-bill-charged-early.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = (c) => `$${(c / 100).toFixed(2)}`;
const DUE = ['2026-02-01', '2026-03-01', '2026-04-01', '2026-05-01', '2026-06-01', '2026-07-01', '2026-08-01', '2026-09-01', '2026-10-01', '2026-11-01', '2026-12-01', '2027-01-01'];
const LOAN = (more = {}) => ({ id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, contractPaymentCents: 120_000,
  billingModel: 'MONTHLY_ON_BALANCE', convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', deposits: [], ...more });
const run = (loan, snapshotDate) => tp.evaluateServicingLoan({ ...loan, snapshotDate });
const says = (r) => `payoff ${usd(r.summary.payoffQuoteCents)}, past due ${usd(r.summary.totalPastDueCents)}, ${r.highlights.daysPastDue} days late`;

/** `onTime` payments on their due dates, then nothing until `day`: all that is past due, and `more`. */
function caughtUp(onTime, day, more, terms = {}) {
  const start = LOAN(terms), amountCents = start.contractPaymentCents;
  start.deposits = DUE.slice(0, onTime).map((effectiveDate, i) => ({ id: `P${i + 1}`, effectiveDate, amountCents }));
  return { ...start, deposits: [...start.deposits, { id: 'CATCH-UP', effectiveDate: day, amountCents: run(start, day).summary.totalPastDueCents + more }] };
}
/** The same loan handed over to a new run on `day`, as docs/INTEGRATION_GUIDE.md says. */
function handedOver(loan, day) {
  const opening = JSON.parse(JSON.stringify(run(loan, day).closingSnapshot)), { deposits, ...terms } = loan;
  return { ...terms, startDate: day, opening, principalCents: opening.principalCents, termMonths: opening.paymentsLeft, contractPaymentCents: opening.regularPaymentCents,
    deposits: deposits.filter((d) => d.effectiveDate > day) };
}
function certified(loan, snapshotDate) {
  const input = { ...loan, snapshotDate }, c = tp.certifyServicingLoan(input, tp.evaluateServicingLoan(input));
  assert.equal(c.status, 'CERTIFIED', c.invariants.filter((x) => !x.passed).map((x) => x.detail).join(' '));
}

test('one run: four payments on time, $5,714.63 on December 22: $208.57 is left and stands on the bill of January 1', () => {
  const loan = caughtUp(4, '2026-12-22', 2_000), last = run(loan, '2026-12-23').bills.at(-1);
  assert.equal(usd(loan.deposits.at(-1).amountCents), '$5714.63');
  assert.equal(`${last.dueDate} ${usd(last.totalDueCents)} ${last.status}`, '2027-01-01 $208.57 UPCOMING');
  assert.equal(says(run(loan, '2027-02-05')), 'payoff $210.93, past due $210.93, 35 days late');
});

test('the snapshot of December 23 names that bill', () => {
  const { paymentsLeft, nextDueDate, principalCents } = run(caughtUp(4, '2026-12-22', 2_000), '2026-12-23').closingSnapshot;
  assert.deepEqual({ paymentsLeft, nextDueDate, principal: usd(principalCents) }, { paymentsLeft: 1, nextDueDate: '2027-01-01', principal: '$208.57' });
});

test('handed over on December 23 and never paid: 35 days late on February 5, as in one run', () => {
  const loan = caughtUp(4, '2026-12-22', 2_000);
  assert.equal(says(run(handedOver(loan, '2026-12-23'), '2027-02-05')), 'payoff $210.93, past due $210.93, 35 days late');
});

test('handed over on December 23 and paid on January 1: closed, as in one run', () => {
  const loan = caughtUp(4, '2026-12-22', 2_000);
  loan.deposits.push({ id: 'REST', effectiveDate: '2027-01-01', amountCents: 20_857 });
  assert.equal(says(run(loan, '2027-01-02')), 'payoff $0.00, past due $0.00, 0 days late');
  assert.equal(says(run(handedOver(loan, '2026-12-23'), '2027-01-02')), 'payoff $0.00, past due $0.00, 0 days late');
});

for (const onTime of [3, 4, 5]) for (const paidOn of ['2026-12-18', '2026-12-28']) for (const more of [1_000, 5_000]) {
  test(`${onTime} payments on time, all that is past due and ${usd(more)} on ${paidOn}: every hand-over until the due date says what one run says`, () => {
    const loan = caughtUp(onTime, paidOn, more);
    for (const day of [paidOn, '2026-12-29', '2026-12-31']) {
      const next = handedOver(loan, day);
      for (const later of ['2026-12-31', '2027-01-01', '2027-01-02', '2027-02-05']) {
        assert.equal(says(run(next, later)), says(run(loan, later)), `handed over ${day}, seen ${later}`);
        certified(next, later);
      }
    }
  });
}

// These pass on 0.23.0 too and have to stay as they are.
test('no early payment window: the same loan is right after a hand-over', () => {
  const loan = caughtUp(4, '2026-12-22', 2_000, { earlyPaymentWindowDays: 0 });
  assert.equal(says(run(handedOver(loan, '2026-12-23'), '2027-02-05')), says(run(loan, '2027-02-05')));
});
for (const billingModel of ['DAILY_SIMPLE_INTEREST', 'AMORTIZED']) test(`${billingModel}: the same loan is right after a hand-over`, () => {
  const loan = caughtUp(4, '2026-12-22', 2_000, { billingModel });
  assert.equal(says(run(handedOver(loan, '2026-12-23'), '2027-02-05')), says(run(loan, '2027-02-05')));
});
test('after the last due date the snapshot still has no next bill, and the open one travels in unpaidBills', () => {
  const { paymentsLeft, nextDueDate, unpaidBills } = run(caughtUp(4, '2026-12-22', 2_000), '2027-01-05').closingSnapshot;
  assert.deepEqual([paymentsLeft, nextDueDate, unpaidBills.map((b) => `${b.dueDate} ${usd(b.remainingCents)}`)], [0, '', ['2027-01-01 $208.85']]); // with four days of interest
});
test('paid in full inside the window: nothing is left and no bill is named', () => {
  const start = caughtUp(4, '2026-12-22', 0), loan = { ...start, deposits: start.deposits.slice(0, -1) };
  loan.deposits = [...loan.deposits, { id: 'ALL', effectiveDate: '2026-12-22', amountCents: run(loan, '2026-12-22').summary.payoffQuoteCents }];
  const { paymentsLeft, nextDueDate, principalCents } = run(loan, '2026-12-23').closingSnapshot;
  assert.deepEqual([paymentsLeft, nextDueDate, principalCents], [0, '', 0]);
});
