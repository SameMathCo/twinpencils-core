// Running list 11: small items left open in 0.18.0. One test or more per item; all loans made up.
// Run:  node --test running-list-11.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

// 1. After the last due date, a tolerance is judged against a last bill that keeps growing with interest.
// $1,000.00 at 12% for 12 months from January 1, 2027, DAILY_SIMPLE_INTEREST, due on the 1st: 11 payments of $88.83, then a
// last one the tolerance lets pass. Nothing is paid after the last due date (January 1, 2028), yet days past due jump from
// 0 to months on one day, when interest has grown the last bill past the tolerance. The same in 0.17.0.
// Any of these passes: judge the tolerance once, on the last bill as it stood on its due date (what I would pick); no
// tolerance after the last due date; or count the days from the day the tolerance is passed.
const LOAN = { id: 'L', name: 'L', startDate: '2027-01-01', firstDueDate: '2027-02-01', principalCents: 100000, annualRatePct: 12, termMonths: 12,
  billingModel: 'DAILY_SIMPLE_INTEREST', convention: 'ACTUAL_365', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO' };
const due = (i) => new Date(Date.UTC(2027, 1 + i, 1)).toISOString().slice(0, 10);
const paid = (last) => [...Array(11).fill(8883), last].map((amountCents, i) => ({ id: `d${String(i).padStart(2, '0')}`, effectiveDate: due(i), amountCents }));
const law = (more, deposits) => {
  let prev = null;
  for (let t = Date.UTC(2028, 0, 1); t <= Date.UTC(2028, 7, 1); t += 86400000) {
    const snap = new Date(t).toISOString().slice(0, 10), dpd = tp.evaluateServicingLoan({ ...LOAN, ...more, snapshotDate: snap, deposits }).highlights.daysPastDue;
    if (prev !== null) assert.ok(dpd === prev + 1 || (dpd === 0 && prev === 0), `${snap}: ${prev} -> ${dpd}`);
    prev = dpd;
  }
};

test('1. 90% rule, last payment $79.95 ($8.81 left): from January 1 to August 1, 2028 days past due rise by one a day or stay 0', () => {
  law({ delinquencyThresholdPctBps: 9000 }, paid(7995)); // 0.18.0: January 27, 0 -> 26, when the loan owes $8.89
});

test('1. $5.00 tolerance, last payment $83.86 ($4.90 left): from January 1 to August 1, 2028 days past due rise by one a day or stay 0', () => {
  law({ delinquencyThresholdCents: 500 }, paid(8386)); // 0.18.0: March 7, 0 -> 66, when the loan owes $5.01
});

// 2. singlePaymentBasis 'ACTUAL_DAYS' changes terms of a year or more that end in whole months.
// Regulation Z, Appendix J (b)(5)(v): "If the unit-period is a year, the number of full unit-periods between 2 dates shall be
// the number of full years (each equal to 12 months) measured back from the later date. The remaining fraction of a
// unit-period shall be (A) The remaining number of months divided by 12 if the remaining interval is equal to a whole
// number of months, or (B) The remaining number of days divided by 365 if the remaining interval is not equal to a whole
// number of months." The choice of "365 divided by the number of days in the term" in (b)(5)(vi) is for terms under a year.
const apr = (pay, singlePaymentBasis) => tp.calculateDatedApr({ advances: [{ date: '2027-01-15', amountCents: 1000000 }],
  payments: [{ date: pay, amountCents: 1200000 }], singlePaymentBasis }).annualPercentageRatePct;

test('2. $10,000.00 advanced on January 15, 2027 and $12,000.00 paid 18, 23 or 33 months later: ACTUAL_DAYS gives the (b)(5)(v)(A) APR', () => {
  for (const [pay, want] of [['2028-07-15', 12.7882], ['2028-12-15', 9.9603], ['2029-10-15', 6.8388]]) {
    assert.ok(Math.abs(apr(pay, 'WHOLE_MONTHS') - want) < 0.00005, `WHOLE_MONTHS ${pay}`);
    assert.ok(Math.abs(apr(pay, 'ACTUAL_DAYS') - want) < 0.00005, `ACTUAL_DAYS ${pay}: ${apr(pay, 'ACTUAL_DAYS')}, want ${want}`); // 0.18.0: 12.8247, 9.9687, 6.844
  }
});

test('2. keep: under a year ACTUAL_DAYS is 365 / days, and leftover days past a year are days / 365 on both bases', () => {
  assert.ok(Math.abs(apr('2027-04-15', 'WHOLE_MONTHS') - 80) < 0.00005); // 12 / 3 months
  assert.ok(Math.abs(apr('2027-04-15', 'ACTUAL_DAYS') - 81.1111) < 0.00005); // 365 / 90 days
  for (const basis of ['WHOLE_MONTHS', 'ACTUAL_DAYS']) {
    assert.ok(Math.abs(apr('2028-08-01', basis) - 12.4235) < 0.00005, basis); // 1 year + 198 days
    assert.ok(Math.abs(apr('2029-01-15', basis) - 9.5445) < 0.00005, basis); // 2 whole years
  }
});

// 3. evaluateLeaseSchedule, BEGINNING_OF_PERIOD with a guaranteed residual: the residual is due at the end of the lease
// (January 1, 2028), but the schedule pays it with the last rent on December 1, 2027. The liability and the totals are right.
const lease = (more) => tp.evaluateLeaseSchedule({ startDate: '2027-01-01', termMonths: 12, monthlyLeasePaymentMinorUnits: 100000, discountRatePct: 6,
  classification: 'FINANCE', guaranteedResidualMinorUnits: 200000, ...more });
const paidOn = (x, date) => x.periods.filter((p) => p.dueDate === date).reduce((a, p) => a + p.leasePaymentMinorUnits, 0);

test('3. BEGINNING_OF_PERIOD, $1,000.00 a month and a $2,000.00 residual: December 1, 2027 pays the rent only', () => {
  const x = lease({ paymentTiming: 'BEGINNING_OF_PERIOD' });
  assert.equal(x.initialLeaseLiabilityMinorUnits, 1356084); // 12 rents at the start of each month + the residual at month 12, at 0.5%
  assert.equal(x.totalLeasePaymentsMinorUnits, 1400000);
  assert.equal(paidOn(x, '2027-12-01'), 100000); // 0.18.0: 300000, rent and residual
});

test('3. keep: END_OF_PERIOD pays the last rent and the residual together on January 1, 2028', () => {
  const x = lease({});
  assert.equal(x.initialLeaseLiabilityMinorUnits, 1350274); // 12 rents at the end of each month + the residual at month 12
  assert.equal(paidOn(x, '2028-01-01'), 300000);
});
