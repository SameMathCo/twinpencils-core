// Rule L-1 (delinquencyThresholdPctBps, the 90% rule) at the end of the loan.
// Uniform Retail Credit Classification and Account Management Policy, 65 FR 36903 (June 12, 2000):
//   "A payment equivalent to 90 percent or more of the contractual payment may be considered a full payment in computing
//    past due status."
// ADR 0012: "Unpaid cents tolerated by delinquencyThresholdPctBps are never forgiven; they remain in remainingDueCents
//   and payoffQuoteCents."
// 0.18.0 (#236) lets each payment of 90% or more satisfy the next bill, which is right while the loan runs: a shortfall
// moves on to a later bill. The last bill has no later bill. On an AMORTIZED loan paid $79.95 of $88.83 every month,
// 0.18.0 counts the twelfth payment as satisfying bill 12, so the loan is never past due again, though it owes $107.57
// a month after the last due date (more than a whole payment) and nothing more is paid. No late fee, and a hand-over
// marks bill 12 as satisfied. DAILY_SIMPLE_INTEREST and MONTHLY_ON_BALANCE are hit for months: their last bill grows with
// interest after the last due date, and the loan shows current until 90% of the grown bill is more than the last payment,
// then months past due at once. 11 payments of $82.61 (93%) and a last one of $88.83: current until August 25, 2028
// (DAILY_SIMPLE_INTEREST) or August 23 (MONTHLY_ON_BALANCE), then 237 or 235 days past due.
// Run:  node --test ninety-percent-at-the-end.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

// $1,000.00 at 12% for 12 months from January 1, 2027, due on the 1st: the payment is $88.83, the last bill $88.76.
const LOAN = { id: 'L', name: 'L', startDate: '2027-01-01', firstDueDate: '2027-02-01', principalCents: 100000, annualRatePct: 12, termMonths: 12,
  billingModel: 'AMORTIZED', convention: 'ACTUAL_365', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO', delinquencyThresholdPctBps: 9000 };
const due = (i) => new Date(Date.UTC(2027, 1 + i, 1)).toISOString().slice(0, 10);
const twelve = (amountCents) => Array.from({ length: 12 }, (_, i) => ({ id: `d${String(i).padStart(2, '0')}`, effectiveDate: due(i), amountCents }));
const run = (snapshotDate, more = {}, deposits = twelve(7995)) => tp.evaluateServicingLoan({ ...LOAN, ...more, snapshotDate, deposits });
const FEE = { lateFeeRule: { graceDays: 10, calculation: { mode: 'FLAT_CENTS', flatCents: 1500 }, applyToLoan: true } };

test('AMORTIZED, twelve payments of $79.95: a month after the last due date it owes $107.57 and is past due', () => {
  const r = run('2028-02-01');
  assert.equal(r.summary.payoffQuoteCents, 10757);
  assert.ok(r.highlights.daysPastDue >= 31, `days past due ${r.highlights.daysPastDue}`); // 0.18.0: 0
  assert.ok(r.summary.totalPastDueCents >= 8876, `past due ${r.summary.totalPastDueCents}`); // 0.18.0: 0
});

test('the same with waterfallScope ALL_DUE_BILLS', () => {
  const r = run('2028-02-01', { waterfallScope: 'ALL_DUE_BILLS' });
  assert.ok(r.highlights.daysPastDue >= 31, `days past due ${r.highlights.daysPastDue}`); // 0.18.0: 0
});

test('payments of $81.00 (91%): a year after the last due date it owes $105.08 and is past due', () => {
  const r = run('2029-01-01', {}, twelve(8100));
  assert.equal(r.summary.payoffQuoteCents, 10508);
  assert.ok(r.highlights.daysPastDue >= 366, `days past due ${r.highlights.daysPastDue}`); // 0.18.0: 0
});

test('a late fee of $15.00 after 10 days: only bill 12 gets one', () => {
  const r = run('2028-02-01', FEE);
  assert.equal(JSON.stringify(r.lateFees.map(f => [f.billNo, f.expectedFeeCents])), '[[12,1500]]'); // 0.18.0: none; 0.17.0: bills 2 to 12 (#236)
});

test('a hand-over on January 20, 2028 keeps bill 12 past due on the other side', () => {
  const h = run('2028-01-20');
  const b12 = h.closingSnapshot.unpaidBills.find(u => u.dueDate === '2028-01-01');
  assert.notEqual(b12.delinquencySatisfied, true); // 0.18.0: true
  const a = tp.evaluateServicingLoan({ ...LOAN, startDate: '2028-01-20', firstDueDate: undefined, snapshotDate: '2028-02-01', opening: h.closingSnapshot, deposits: [] });
  assert.ok(a.highlights.daysPastDue >= 31, `days past due ${a.highlights.daysPastDue}`); // 0.18.0: 0
});

// DAILY_SIMPLE_INTEREST and MONTHLY_ON_BALANCE: 11 payments of 93% and a full last one leave $73.38 or $73.63 owed a month later.
for (const [billingModel, payoff] of [['DAILY_SIMPLE_INTEREST', 7338], ['MONTHLY_ON_BALANCE', 7363]]) {
  test(`${billingModel}, 11 payments of $82.61 (93%) and a last one of $88.83: past due a month after the last due date`, () => {
    const deposits = [...Array(11).fill(8261), 8883].map((amountCents, i) => ({ id: `d${String(i).padStart(2, '0')}`, effectiveDate: due(i), amountCents }));
    const r = tp.evaluateServicingLoan({ ...LOAN, billingModel, snapshotDate: '2028-02-01', deposits });
    assert.equal(r.summary.payoffQuoteCents, payoff);
    assert.ok(r.highlights.daysPastDue >= 31, `days past due ${r.highlights.daysPastDue}`); // 0.18.0: 0 until late August 2028, then 237 or 235 at once
  });
}

// Found by the law "with nothing paid in between, days past due rise by one a day" on made-up loans.
// $5,234.47 at 24% for 6 months from September 22, 2026, DAILY_SIMPLE_INTEREST, ACTUAL_ACTUAL; every payment 90% to 95%
// of a bill. After the last due date (March 22, 2027) it owes $459.04 and more each day.
const SIX = { id: 'L', name: 'L', startDate: '2026-09-22', firstDueDate: '2026-10-22', principalCents: 523447, annualRatePct: 24, termMonths: 6,
  billingModel: 'DAILY_SIMPLE_INTEREST', convention: 'ACTUAL_ACTUAL', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO', delinquencyThresholdPctBps: 9000,
  deposits: [['2026-10-23', 86900], ['2026-11-20', 88769], ['2026-12-23', 86900], ['2027-01-22', 84097], ['2027-02-23', 84097], ['2027-03-21', 85966]]
    .map(([effectiveDate, amountCents], i) => ({ id: `d0${i}`, effectiveDate, amountCents })) };

test('six-month loan: from March 22 to April 22, 2027 days past due rise by one a day, never in a jump', () => {
  let prev = null;
  for (let t = Date.UTC(2027, 2, 22); t <= Date.UTC(2027, 3, 22); t += 86400000) {
    const snap = new Date(t).toISOString().slice(0, 10), dpd = tp.evaluateServicingLoan({ ...SIX, snapshotDate: snap }).highlights.daysPastDue;
    if (prev !== null) assert.ok(dpd === prev + 1 || (dpd === 0 && prev === 0), `${snap}: ${prev} -> ${dpd}`); // 0.18.0: March 25, 0 -> 3
    prev = dpd;
  }
  assert.ok(prev > 0);
});

// Keep #236: while the loan runs, payments of 90% in a row stay current, in all three models.
for (const billingModel of ['AMORTIZED', 'DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE']) {
  test(`keep (#236): three payments of 90% in a row are current on April 20, 2027, no late fee, ${billingModel}`, () => {
    const first = tp.evaluateServicingLoan({ ...LOAN, billingModel, snapshotDate: '2027-02-01', deposits: [] });
    const deposits = first.bills.slice(0, 3).map((b, i) => ({ id: `d${i}`, effectiveDate: b.dueDate, amountCents: Math.ceil(b.totalDueCents * 0.9) }));
    const r = tp.evaluateServicingLoan({ ...LOAN, ...FEE, billingModel, snapshotDate: '2027-04-20', deposits });
    assert.equal(r.highlights.daysPastDue, 0);
    assert.deepEqual(r.lateFees, []);
  });
}
