// A due date that is moved to the last day of February. The bill up to it is longer, and a later date never costs less.
// Run:  node --test moved-to-february-28.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = c => '$' + (c / 100).toFixed(2);
const MODELS = ['DAILY_SIMPLE_INTEREST', 'AMORTIZED', 'MONTHLY_ON_BALANCE'];
// $10,000.00 at 12%, only interest is owed: a whole month costs $100.00. The bill of February is moved to `newDueDate`, agreed on the due date in January.
const loan = (billingModel, convention, dueDay, year, newDueDate, more) => {
  const day = String(dueDay).padStart(2, '0');
  return {
    id: 'L', name: 'L', startDate: `${year - 1}-12-${day}`, firstDueDate: `${year}-01-${day}`, snapshotDate: `${year}-01-${day}`, principalCents: 1000000, annualRatePct: 12,
    termMonths: 24, interestOnlyPeriods: 23, billingModel, convention, roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO', deposits: [],
    ...(billingModel === 'MONTHLY_ON_BALANCE' && { partialMonths: 'BY_DAYS' }),
    changes: [{ type: 'DUE_DATE', id: 'c', effectiveDate: `${year}-01-${day}`, dueDate: `${year}-02-${day}`, newDueDate }], ...more,
  };
};
const cost = (...args) => usd(tp.evaluateServicingLoan(loan(...args)).bills.find(b => b.dueDate === args[4]).scheduledInterestCents);

// ACTUAL_ACTUAL_ICMA: "the transition period counts whole months from the previous due day plus remaining days" (CALCULATION_SPEC, #53, #72, #78).
for (const billingModel of MODELS) {
  test(`${billingModel}: due on the 7th, moved to the end of February 2027, is one month and 21 of 28 days`, () => {
    const row = ['2027-02-27', '2027-02-28', '2027-03-01'].map(d => cost(billingModel, 'ACTUAL_ACTUAL_ICMA', 7, 2027, d));
    assert.deepEqual(row, ['$171.43', '$175.00', '$178.57']); // 20, 21 and 22 of the 28 days from February 7 to March 7
  });
  test(`${billingModel}: in a leap year February 29 is one month and 22 of 29 days`, () => {
    const row = ['2028-02-28', '2028-02-29', '2028-03-01'].map(d => cost(billingModel, 'ACTUAL_ACTUAL_ICMA', 7, 2028, d));
    assert.deepEqual(row, ['$172.41', '$175.86', '$179.31']);
  });
  test(`${billingModel}: due on the 15th or the 20th, too`, () => {
    assert.deepEqual([15, 20].map(day => cost(billingModel, 'ACTUAL_ACTUAL_ICMA', day, 2027, '2027-02-28')), ['$146.43', '$128.57']); // 13 and 8 of 28 days
  });
  test(`${billingModel}: the certificate goes with the right amount`, () => {
    const l = loan(billingModel, 'ACTUAL_ACTUAL_ICMA', 7, 2027, '2027-02-28', { snapshotDate: '2027-06-28' });
    assert.equal(usd(tp.evaluateServicingLoan(l).summary.accruedInterestToSnapshotCents), '$675.00'); // $100.00 + $175.00 + four whole months
    assert.equal(tp.certifyServicingLoan(l).status, 'CERTIFIED');
  });
  // 30/360 is what the rule of #210 is for. It has to stay.
  test(`keep: ${billingModel}: with 30/360 the bill to February 28 is 51 days, and the ones after it are whole months`, () => {
    for (const convention of ['THIRTY_360', 'THIRTY_360_US']) {
      const l = loan(billingModel, convention, 7, 2027, '2027-02-28', { snapshotDate: '2027-04-28' });
      assert.deepEqual(tp.evaluateServicingLoan(l).bills.slice(1, 4).map(b => usd(b.scheduledInterestCents)), ['$170.00', '$100.00', '$100.00'], convention);
      const end = { ...l, changes: [{ ...l.changes[0], dueDay: 31 }], snapshotDate: '2027-04-30' }; // moved to the end of the month for good: day 30
      assert.deepEqual(tp.evaluateServicingLoan(end).bills.slice(1, 4).map(b => usd(b.scheduledInterestCents)), ['$176.67', '$100.00', '$100.00'], convention);
    }
  });
}
