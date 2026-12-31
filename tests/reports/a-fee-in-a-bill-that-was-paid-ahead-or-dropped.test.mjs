// A fee inside a bill (perTermFees), when that bill was paid ahead, was dropped by a change, or is the last one.
// Guide, page 10: with feesCountTowardDelinquency left out, a payment of the regular amount doesn't leave a bill open by the fee.
//
// $10,000.00 at 12% for 12 months from 2026-01-01, $888.49 a month, THIRTY_360, FIFO, ROUND_HALF_UP. One bill has a $5.00 fee in it.
// A late fee of $15.00 comes 10 days after a due date. The borrower gets the list of bills and pays each one to the cent, on its day.
//
// All loans made up.  Run:  node --test a-fee-in-a-bill-that-was-paid-ahead-or-dropped.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';

await tp.init();

const usd = (cents) => (cents / 100).toFixed(2);
const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
const LATE = { graceDays: 10, calculation: { mode: 'FLAT_CENTS', flatCents: 1_500 }, applyToLoan: true };
const FEES = (...periods) => periods.map((period) => ({ period, feeCents: 500, label: 'Fee' }));
const LOAN = (billingModel, more = {}) => ({
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel,
  convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO', ...more,
});
const at = (loan, paid, snapshotDate) => ({ ...loan, deposits: paid.filter(([d]) => d <= snapshotDate).map(([effectiveDate, amountCents], i) => ({ id: `P${i}`, effectiveDate, amountCents })), snapshotDate });
const run = (loan, paid, day) => tp.evaluateServicingLoan(at(loan, paid, day));
// pays what is past due on `day`, then every later bill on its due date, each exactly as the report of that day lists it
const payTheList = (loan, paid, day) => {
  const r = run(loan, paid, day), now = r.summary.totalPastDueCents;
  const later = r.bills.filter((b) => b.dueDate > day && b.remainingDueCents > 0).map((b) => [b.dueDate, b.remainingDueCents]);
  return [...paid, ...(now > 0 ? [[day, now]] : []), ...later];
};
const end = (loan, paid, day) => { const r = run(loan, paid, day); return `${usd(r.summary.payoffQuoteCents)} left, ${r.lateFees.length} late fees`; };

test('AMORTIZED, the fee is in the April bill, March and April are paid on February 15: no bill is short, no late fee comes', () => {
  const loan = LOAN('AMORTIZED', { contractPaymentCents: 88_849, perTermFees: FEES(3), lateFeeRule: LATE });
  const paid = payTheList(loan, [['2026-02-01', 88_849], ['2026-02-15', 2 * 88_849]], '2026-02-28');
  const may = run(loan, paid, '2026-05-15');
  assert.equal(`past due ${usd(may.summary.totalPastDueCents)}, late fees ${may.lateFees.length}`, 'past due 0.00, late fees 0');
  assert.equal(end(loan, paid, '2027-01-01'), '0.00 left, 0 late fees');
  assert.equal(tp.certifyServicingLoan(at(loan, paid, '2026-02-28')).status, 'CERTIFIED');
});

test('the March bill has the fee and is missed, then a re-age or a new agreement drops it: the listed bills close the loan', () => {
  const day = '2026-04-20', paid = [['2026-02-01', 88_849]];
  const changes = {
    'RE_AGE, moveMissedToEnd: false': { type: 'RE_AGE', moveMissedToEnd: false },
    RE_AGE: { type: 'RE_AGE' },
    'MODIFY, pastDueBills: CLEAR': { type: 'MODIFY', firstDueDate: '2026-05-01', payments: 12, unpaidInterest: 'ADD_TO_PRINCIPAL', pastDueBills: 'CLEAR' },
  };
  for (const model of MODELS) {
    for (const [name, change] of Object.entries(changes)) {
      const loan = LOAN(model, { contractPaymentCents: 88_849, perTermFees: FEES(2), lateFeeRule: LATE, changes: [{ id: 'C', effectiveDate: '2026-04-15', ...change }] });
      // two late fees came before April 15
      assert.equal(end(loan, payTheList(loan, paid, day), '2027-06-01'), '0.00 left, 2 late fees', `${model}, ${name}`);
    }
  }
});

test("MONTHLY_ON_BALANCE with 'DUE_DATE': two bills on February 1 and two on March 1, the listed bills close the loan", () => {
  for (const periods of [[2], [3], [4], [2, 3], [3, 4], [2, 3, 4], [1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12]]) {
    const loan = LOAN('MONTHLY_ON_BALANCE', { regularPaymentsCountFrom: 'DUE_DATE', perTermFees: FEES(...periods) });
    for (const [paid, day] of [[[['2026-02-01', 2 * 88_849]], '2026-02-10'], [[['2026-02-01', 2 * 88_849], ['2026-03-01', 2 * 88_849]], '2026-03-22']]) {
      assert.equal(end(loan, payTheList(loan, paid, day), '2027-01-01'), '0.00 left, 0 late fees', `fee in ${periods}, seen ${day}`);
    }
  }
});

test('the last bill was covered before its due date and a rest is open: the bill lists its own fee too', () => {
  // 6 months, $1,725.48 a month, each payment five days late, $1,726.00 on June 20
  const late = ['2026-02-06', '2026-03-06', '2026-04-06', '2026-05-06', '2026-06-06'].map((d) => [d, 172_548]);
  const loan = LOAN('DAILY_SIMPLE_INTEREST', { termMonths: 6, perTermFees: FEES(6) }), paid = [...late, ['2026-06-20', 172_600]];
  const listed = run(loan, paid, '2026-06-20').bills.at(-1);
  // $7.82 on June 20 and 11 days of interest are $7.85, and the fee
  assert.equal(usd(listed.remainingDueCents), '12.85');
  assert.equal(end(loan, [...paid, ['2026-07-01', listed.remainingDueCents]], '2026-07-01'), '0.00 left, 0 late fees');
});

test('a fee larger than an interest-only bill: the loan asks what was disclosed', () => {
  // $2,500.00, 12 months, two of them interest-only ($25.00), $30.00 in every bill. The borrower pays what the bills ask, each on its due date.
  for (const model of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE']) {
    const loan = LOAN(model, { principalCents: 250_000, interestOnlyPeriods: 2, perTermFees: Array.from({ length: 12 }, (_, k) => ({ period: k + 1, feeCents: 3_000, label: 'Fee' })) });
    const start = run(loan, [], '2026-01-01'), dates = start.bills.map((b) => b.dueDate), paid = [], asked = [];
    for (const day of dates) {
      const r = run(loan, paid, day), due = r.bills.filter((b) => b.dueDate <= day).reduce((s, b) => s + b.remainingDueCents, 0);
      assert.equal(r.highlights.daysPastDue, 0, `${model}, ${day}: paid on time, so not past due`);
      asked.push(usd(due));
      paid.push([day, due]);
    }
    assert.deepEqual(asked, start.tila.paymentSchedule.map((p) => usd(p.paymentAmountCents)), model);
  }
});

test('control: every bill on its due date', () => {
  for (const model of MODELS) {
    for (const periods of [[3], [2, 3, 4]]) {
      const loan = LOAN(model, { contractPaymentCents: 88_849, perTermFees: FEES(...periods), lateFeeRule: LATE });
      assert.equal(end(loan, payTheList(loan, [['2026-02-01', 88_849]], '2026-02-01'), '2027-01-01'), '0.00 left, 0 late fees', `${model}, ${periods}`);
    }
  }
});

test('control: $5.00 less than the bill is still $5.00 short', () => {
  for (const model of MODELS) {
    const r = run(LOAN(model, { contractPaymentCents: 88_849, lateFeeRule: LATE }), [['2026-02-01', 88_849], ['2026-03-01', 88_349]], '2026-03-20');
    assert.equal(`past due ${usd(r.summary.totalPastDueCents)}, late fees ${r.lateFees.length}`, 'past due 5.00, late fees 1', model);
  }
});
