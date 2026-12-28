// Rule L-1 (delinquencyThresholdPctBps: 9000) when the schedule ends before the term. 0.19.0 (#240, #241) adds the law
// "after the last due date, with nothing paid, days past due rise by one a day, never in a jump", and judges the last bill
// "as it stood on its due date (excluding post-maturity interest growth)". A closingSnapshot hand-over has to give the
// same answer as one run.
// The same $1,000 loan: $130.00 paid on each due date from February 1 to September 1, 2027, then 93% of the October 1
// bill, then nothing. The October 1 bill counts as paid under the 90% rule. What is left goes onto the term's last bill
// (January 1, 2028, a $0.00 bill), and that bill is judged against 90% of $0.00: the first cent of interest that lands
// on it makes the loan past due, counted from January 1, 2028. Same on 0.18.0.
// All loans made up.  Run:  node --test ninety-percent-when-the-schedule-ends-early.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const PAID = ['2027-02-01', '2027-03-01', '2027-04-01', '2027-05-01', '2027-06-01', '2027-07-01', '2027-08-01', '2027-09-01']
  .map((effectiveDate, i) => ({ id: `P${i}`, effectiveDate, amountCents: 13_000 }));
// October 1, 2027: $5.40 of the $5.78 bill on MONTHLY_ON_BALANCE, $5.00 of the $5.41 bill on DAILY_SIMPLE_INTEREST (93%, 92%).
const OCTOBER = { MONTHLY_ON_BALANCE: 540, DAILY_SIMPLE_INTEREST: 500 };
const LOAN = (billingModel, more = {}) => ({ id: 'L', name: 'L', startDate: '2027-01-01', principalCents: 100_000, annualRatePct: 12,
  termMonths: 12, billingModel, convention: 'ACTUAL_365', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP',
  delinquencyThresholdPctBps: 9000, paymentOverrides: Array.from({ length: 12 }, (_, i) => ({ period: i + 1, paymentCents: 13_000 })),
  deposits: [...PAID, { id: 'P8', effectiveDate: '2027-10-01', amountCents: OCTOBER[billingModel] }], ...more });

test('MONTHLY_ON_BALANCE: from January 2 to March 1, 2028 days past due rise by at most one a day', () => {
  let prev = null;
  for (let t = Date.UTC(2028, 0, 2); t <= Date.UTC(2028, 2, 1); t += 86_400_000) {
    const snapshotDate = new Date(t).toISOString().slice(0, 10);
    const r = tp.evaluateServicingLoan(LOAN('MONTHLY_ON_BALANCE', { snapshotDate }));
    const dpd = r.highlights.daysPastDue;
    if (prev) assert.ok(dpd <= prev.dpd + 1,
      `${prev.day}: ${prev.dpd} days past due, payoff ${prev.payoff} cents; ${snapshotDate}: ${dpd} days past due, payoff ${r.summary.payoffQuoteCents} cents, nothing paid in between`);
    prev = { day: snapshotDate, dpd, payoff: r.summary.payoffQuoteCents };
  }
});

for (const billingModel of ['MONTHLY_ON_BALANCE', 'DAILY_SIMPLE_INTEREST']) {
  test(`${billingModel}: a hand-over on January 15, 2028 gives the same days past due on March 1, 2028 as one run`, () => {
    const h = tp.evaluateServicingLoan(LOAN(billingModel, { snapshotDate: '2028-01-15' }));
    const after = tp.evaluateServicingLoan({ ...LOAN(billingModel), startDate: '2028-01-15', firstDueDate: undefined, snapshotDate: '2028-03-01',
      opening: h.closingSnapshot, deposits: [] });
    const straight = tp.evaluateServicingLoan(LOAN(billingModel, { snapshotDate: '2028-03-01' }));
    assert.equal(after.highlights.daysPastDue, straight.highlights.daysPastDue,
      `after the hand-over ${after.highlights.daysPastDue} days, one run ${straight.highlights.daysPastDue} days; the hand-over carried ${JSON.stringify(h.closingSnapshot.unpaidBills.map((u) => [u.dueDate, u.remainingCents, u.delinquencySatisfied]))}`);
  });
}
