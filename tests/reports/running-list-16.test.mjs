// Running list 16. One test per point, in the order of the list. All five fail on 0.25.0 and on main (5b121bb).
// $10,000.00 at 12%, THIRTY_360, FIFO, ROUND_HALF_UP, unless a test says otherwise. All loans made up.
// Run:  node --test running-list-16.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const LOAN = { id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel: 'MONTHLY_ON_BALANCE', convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP' };
const MODELS = ['MONTHLY_ON_BALANCE', 'AMORTIZED', 'DAILY_SIMPLE_INTEREST'];
const see = (loan, snapshotDate, deposits = []) => tp.evaluateServicingLoan({ ...loan, snapshotDate, deposits });
const payoff = (loan, day, deposits) => see(loan, day, deposits).summary.payoffQuoteCents;
const add = (day, n) => new Date(Date.parse(day) + n * 864e5).toISOString().slice(0, 10);

test("1. DUE_DATE: a RE_AGE on April 10 doesn't change what the days before it cost: $177.10 by then", () => {
  // three payments of $3,400.22 from February 1, nothing paid. February $100.00 on $10,000.00, March $67.00 on $6,699.78, 9 days of April on $3,366.56: $10.10
  const loan = { ...LOAN, startDate: '2026-02-01', termMonths: 3, partialMonths: 'BY_DAYS', regularPaymentsCountFrom: 'DUE_DATE' };
  const aged = { ...loan, changes: [{ id: 'A', type: 'RE_AGE', effectiveDate: '2026-04-10', moveMissedToEnd: false }] };
  assert.equal(payoff(loan, '2026-04-10'), 1_017_710); // without the agreement
  assert.equal(payoff(aged, '2026-04-09'), 1_017_598); // the day before it
  assert.equal(payoff(aged, '2026-04-10'), 1_017_710);
});

test('2. BY_DAYS: a rate change inside a month that an early payment was charged for, and the loan moved to a new system in between', () => {
  // $888.49 on January 20 is charged $100.00 for January. 20% from January 25: 24 days at 12% and 6 at 20% are $113.33, so $13.33 is still owed
  const loan = { ...LOAN, partialMonths: 'BY_DAYS' }, paid = [{ id: 'P', effectiveDate: '2026-01-20', amountCents: 88_849 }], changes = [{ id: 'R', type: 'RATE', effectiveDate: '2026-01-25', annualRatePct: 20, payment: 'KEEP' }];
  assert.equal(payoff({ ...loan, changes }, '2026-02-01', paid), 921_151 + 1_333);
  const opening = see(loan, '2026-01-22', paid).closingSnapshot;
  const moved = { ...loan, principalCents: opening.principalCents, termMonths: opening.paymentsLeft, contractPaymentCents: opening.regularPaymentCents, opening, changes };
  const off = {};
  if (payoff(moved, '2026-02-01') !== 922_484) off['moved on January 22, owed on February 1'] = payoff(moved, '2026-02-01');
  if (payoff({ ...loan, changes }, '2026-01-24', paid) !== 921_151) off['one run, owed on January 24, a day before the new rate'] = payoff({ ...loan, changes }, '2026-01-24', paid);
  assert.deepEqual(off, {});
});

test('3. BY_DAYS, BI_WEEKLY, THIRTY_360: a payoff before the due date is not more than on the due date', () => {
  // every bill paid on its due date. The two weeks to March 8, 2027 cost $27.23 on $5,900.39; March 7 is 15 days after February 22 by 30/360: $29.50
  const loan = { ...LOAN, startDate: '2026-12-14', paymentFrequency: 'BI_WEEKLY', partialMonths: 'BY_DAYS' };
  const paid = see(loan, loan.startDate).bills.filter((b) => b.dueDate < '2027-03-08').map((b) => ({ id: `B${b.billNo}`, effectiveDate: b.dueDate, amountCents: b.totalDueCents }));
  const onTheDay = payoff(loan, '2027-03-08', paid), more = [];
  for (let day = '2027-02-23'; day < '2027-03-08'; day = add(day, 1)) if (payoff(loan, day, paid) > onTheDay) more.push(`${day}: ${payoff(loan, day, paid)}, on March 8: ${onTheDay}`);
  assert.deepEqual(more, []);
});

test('4. a payment dated before the start of the loan: refused, or taken and certified, in every billing model', () => {
  const loan = { ...LOAN, startDate: '2026-02-01', snapshotDate: '2026-03-02', deposits: [{ id: 'P', effectiveDate: '2026-01-25', amountCents: 50_000 }] }, status = {};
  for (const billingModel of MODELS) try { tp.evaluateServicingLoan({ ...loan, billingModel }); status[billingModel] = tp.certifyServicingLoan({ ...loan, billingModel }).status; } catch { status[billingModel] = 'CERTIFIED'; }
  assert.deepEqual(status, { MONTHLY_ON_BALANCE: 'CERTIFIED', AMORTIZED: 'CERTIFIED', DAILY_SIMPLE_INTEREST: 'CERTIFIED' });
});

test('5. a SKIP, DUE_DATE or PAYMENT agreed after the day of the report is not in its bills, and the report says so', () => {
  const later = [
    { id: 'C', type: 'SKIP', effectiveDate: '2026-03-20', dueDate: '2026-04-01', interest: 'WAIVED', extendTerm: true },
    { id: 'C', type: 'DUE_DATE', effectiveDate: '2026-03-20', dueDate: '2026-04-01', newDueDate: '2026-04-15' },
    { id: 'C', type: 'PAYMENT', effectiveDate: '2026-03-20', firstDueDate: '2026-04-01', paymentCents: 100_000 },
  ], silent = [];
  for (const billingModel of MODELS) for (const change of later) {
    const plain = see({ ...LOAN, billingModel }, '2026-03-10'), report = see({ ...LOAN, billingModel, changes: [change] }, '2026-03-10');
    const same = JSON.stringify(plain.bills.map((b) => [b.dueDate, b.totalDueCents])) === JSON.stringify(report.bills.map((b) => [b.dueDate, b.totalDueCents]));
    if (same && !report.warnings.some((w) => w.id === 'C')) silent.push(`${billingModel}, ${change.type}`);
  }
  assert.deepEqual(silent, []);
});
