// An agreed payment that pays the loan off before its last month leaves the last bills at $0. When the borrower
// pays less and later, interest grows and principal is left after every bill is paid by amount. That leftover must
// sit on a bill, and the new post-maturity law must hold on the library's own output. All loans made up.
// Run:  node --test leftover-after-an-early-last-bill.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

// $1,000.00 at 12% for 12 months from January 1, 2027, DAILY_SIMPLE_INTEREST, ACTUAL_365, due on the 1st, with an
// agreed payment of $130.00 a month. The schedule is 8 x $130.00, $5.41 on October 1, then $0.00 for November,
// December and January. The borrower pays $100.00 on each due date through October 1, and on November 20 the rest
// of the bills ($145.41): every bill is paid by amount, but paying less and later cost more interest, and $13.65 of
// principal is left. Worked out without the library in leftover-after-an-early-last-bill.py (exact fractions).
const LOAN = { id: 'L', name: 'L', startDate: '2027-01-01', principalCents: 100_000, annualRatePct: 12, termMonths: 12,
  billingModel: 'DAILY_SIMPLE_INTEREST', convention: 'ACTUAL_365', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP',
  paymentOverrides: Array.from({ length: 12 }, (_, i) => ({ period: i + 1, paymentCents: 13_000 })) };
const DUE = ['2027-02-01', '2027-03-01', '2027-04-01', '2027-05-01', '2027-06-01', '2027-07-01', '2027-08-01', '2027-09-01', '2027-10-01'];
const deposits = (short = 0) => [...DUE.map((d, i) => ({ id: `P${i}`, effectiveDate: d, amountCents: 10_000 })),
  { id: 'TOPUP', effectiveDate: '2027-11-20', amountCents: 14_541 - short }];
const on = (snapshotDate, short = 0) => ({ ...LOAN, snapshotDate, deposits: deposits(short) });
const usd = (c) => `$${(c / 100).toFixed(2)}`;
const billed = (r) => r.bills.reduce((a, b) => a + b.remainingDueCents, 0);
// Every bill's fees, interest and principal add up to its total, and what is left is the total less what was paid.
const partsOff = (r) => r.bills.filter((b) => b.scheduledFeesCents + b.scheduledInterestCents + b.scheduledPrincipalCents !== b.totalDueCents
  || b.totalDueCents - b.totalPaidCents !== b.remainingDueCents).map((b) => `${b.dueDate}: ${b.scheduledFeesCents}+${b.scheduledInterestCents}+${b.scheduledPrincipalCents} of ${b.totalDueCents}, ${b.remainingDueCents} left`);
// The first bill not yet past due that has money due is the one summary.nextUpcomingDueDate names.
const nextDue = (r, seen) => r.bills.find((b) => b.dueDate >= seen && b.remainingDueCents > 0)?.dueDate ?? null;
const certify = (input) => { const c = tp.certifyServicingLoan(input);
  return [c.status, (c.invariants ?? []).filter((q) => q.passed === false).map((q) => q.detail).join(' | ')]; };

test('control (holds today): the schedule and the numbers worked out without the library', () => {
  const r = tp.evaluateServicingLoan({ ...LOAN, snapshotDate: '2027-01-01', deposits: [] });
  assert.deepEqual(r.bills.map((b) => b.totalDueCents), [13000, 13000, 13000, 13000, 13000, 13000, 13000, 13000, 541, 0, 0, 0]);
  for (const [seen, payoff] of [['2027-11-25', 1367], ['2027-12-15', 1376], ['2028-01-15', 1390]]) {
    const s = tp.evaluateServicingLoan(on(seen)).summary;
    assert.equal(s.remainingPrincipalCents, 1365, seen);
    assert.equal(s.payoffQuoteCents, payoff, seen);
  }
});

test('control (holds today): the same loan paid as billed closes on October 1, 2027', () => {
  const sched = tp.evaluateServicingLoan({ ...LOAN, snapshotDate: '2027-01-01', deposits: [] }).bills;
  const input = { ...LOAN, snapshotDate: '2027-10-15', deposits: sched.filter((b) => b.totalDueCents > 0)
    .map((b, i) => ({ id: `P${i}`, effectiveDate: b.dueDate, amountCents: b.totalDueCents })) };
  assert.equal(tp.evaluateServicingLoan(input).summary.payoffQuoteCents, 0);
  assert.equal(certify(input)[0], 'CERTIFIED');
});

for (const seen of ['2027-11-25', '2027-12-15']) {
  test(`seen ${seen}: the $13.65 left is on an open bill, so paying the bills as listed closes the loan`, () => {
    // CALCULATION_SPEC: open bills align "so paying every listed open bill on its due date (or snapshotDate if past
    // due) closes the loan at exact $0.00 owed". Either fix passes: the leftover due on the next due date, or on the
    // term's last due date (January 1, 2028).
    const r = tp.evaluateServicingLoan(on(seen));
    assert.ok(billed(r) >= r.summary.payoffQuoteCents,
      `open bills add up to ${usd(billed(r))} while ${usd(r.summary.payoffQuoteCents)} is owed; bills: ${r.bills.slice(8).map((b) => `${b.dueDate} ${usd(b.remainingDueCents)} ${b.status}`).join(', ')}`);
    assert.deepEqual(partsOff(r), [], 'every bill adds up');
    assert.equal(r.summary.nextUpcomingDueDate, nextDue(r, seen), 'the next due date is the bill with money due');
  });
  test(`seen ${seen}: the certificate passes, and a matured balance is never 0 days past due`, () => {
    const r = tp.evaluateServicingLoan(on(seen)), [status, detail] = certify(on(seen));
    assert.ok(!(r.highlights.maturedBalanceCents > 0 && r.highlights.daysPastDue === 0),
      `maturedBalanceCents ${r.highlights.maturedBalanceCents}, daysPastDue 0`);
    assert.equal(status, 'CERTIFIED', detail);
  });
}

test('the same with the November 20 payment $5.00 short: October stays $5.00 past due and the rest is still billed', () => {
  // The post-maturity law doesn't fire here (the loan is past due), but the $13.65 is still on no bill.
  const r = tp.evaluateServicingLoan(on('2027-11-25', 500));
  assert.ok(r.highlights.daysPastDue > 0);
  assert.ok(billed(r) >= r.summary.payoffQuoteCents, `open bills add up to ${usd(billed(r))} while ${usd(r.summary.payoffQuoteCents)} is owed`);
  assert.deepEqual(partsOff(r), [], 'every bill adds up');
  assert.equal(r.summary.nextUpcomingDueDate, nextDue(r, '2027-11-25'), 'the next due date is the bill with money due');
  const oct = r.bills.find((b) => b.dueDate === '2027-10-01');
  assert.equal(oct.remainingDueCents, 500, 'October keeps its $5.00');
});

test('keep (holds today): two weeks after the last due date, the leftover is past due and the certificate passes', () => {
  const r = tp.evaluateServicingLoan(on('2028-01-15')), [status, detail] = certify(on('2028-01-15'));
  assert.ok(r.highlights.daysPastDue > 0);
  assert.ok(r.summary.totalPastDueCents >= r.summary.remainingPrincipalCents);
  assert.deepEqual(partsOff(r), [], 'every bill adds up');
  assert.equal(status, 'CERTIFIED', detail);
});
