// $10,000.00 at 12% for 12 months from January 1, 2026, ACTUAL_365, 12 payments of $888.49 at most.
// The agreement says: "If less than $5.01 is left after the last payment, you don't have to pay it." -> smallBalanceCents: 500
// The borrower pays 11 bills on their due dates. The last payment, on January 1, 2027, is $4.99 short. The lender writes the $4.99 off.
// On January 1 the report is right: paid in full, $4.99 written off. But the loan does not stay closed. Interest still runs on the $4.99:
//   January 5: closed, and now $5.00 is written off.  February 1: open again, $5.04 owed, 31 days past due.  January 1, 2028: $5.59, 365 days.
// CALCULATION_SPEC: "the residual balance is written off (`writtenOffSmallBalanceCents`) and the loan closes cleanly."
// All loans made up.  Run:  node --test a-small-rest-is-written-off-once.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
const BASE = (billingModel) => ({ id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, contractPaymentCents: 88_849,
  billingModel, convention: 'ACTUAL_365', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', smallBalanceCents: 500 });
const ELEVEN = ['02', '03', '04', '05', '06', '07', '08', '09', '10', '11', '12'].map((m) => ({ id: `P${m}`, effectiveDate: `2026-${m}-01`, amountCents: 88_849 }));
const LAST = '2027-01-01';
const owedOn = (billingModel, snapshotDate) => tp.evaluateServicingLoan({ ...BASE(billingModel), snapshotDate, deposits: ELEVEN }).summary.payoffQuoteCents;
/** The last payment comes on `day` and leaves `rest` cents. */
const lastPayment = (billingModel, day, rest, more = {}) => ({ id: 'P-LAST', effectiveDate: day, amountCents: owedOn(billingModel, day) - rest, ...more });

function look(billingModel, snapshotDate, last, more = {}) {
  const input = { ...BASE(billingModel), ...more, snapshotDate, deposits: [...ELEVEN, last] };
  const r = tp.evaluateServicingLoan(input);
  assert.equal(tp.certifyServicingLoan(input).status, 'CERTIFIED');
  return { closed: r.highlights.isPaidInFull, on: r.highlights.paidOffDate, writtenOff: r.summary.writtenOffSmallBalanceCents, owed: r.summary.payoffQuoteCents, daysLate: r.highlights.daysPastDue, lateFees: r.lateFees };
}
const CLOSED = (on, writtenOff) => ({ closed: true, on, writtenOff, owed: 0, daysLate: 0, lateFees: [] });

for (const model of MODELS) {
  test(`${model}: the last payment is $4.99 short on January 1: closed that day, $4.99 written off`, () => {
    assert.deepEqual(look(model, LAST, lastPayment(model, LAST, 499)), CLOSED(LAST, 499));
  });

  test(`${model}: the same loan stays closed, with the same $4.99, on every later day`, () => {
    for (const day of ['2027-01-05', '2027-02-01', '2028-01-01']) assert.deepEqual(look(model, day, lastPayment(model, LAST, 499)), CLOSED(LAST, 499), `on ${day}`);
  });

  test(`${model}: the last payment comes on January 15 and leaves $4.04: closed on January 15, not on January 1`, () => {
    const last = lastPayment(model, '2027-01-15', 404);
    assert.equal(look(model, '2027-01-14', last).closed, false, 'the day before');
    for (const day of ['2027-01-15', '2027-02-20', '2027-12-01']) assert.deepEqual(look(model, day, last), CLOSED('2027-01-15', 404), `on ${day}`);
  });

  test(`${model}: a loan that is closed gets no late fee`, () => {
    const lateFeeRule = { graceDays: 10, calculation: { mode: 'FLAT_CENTS', flatCents: 1_500 } };
    assert.deepEqual(look(model, '2027-01-20', lastPayment(model, LAST, 499), { lateFeeRule }), CLOSED(LAST, 499));
  });

  test(`${model}: at the end of January the books show $4.99 forgiven and nothing owed, and February shows nothing`, () => {
    const loan = { ...BASE(model), snapshotDate: '2027-06-01', deposits: [...ELEVEN, lastPayment(model, LAST, 499)] };
    const month = (from, through) => { const { principal: p, interest: i } = tp.monthEndTotals({ loan, from, through }); return { forgiven: p.activity.forgivenCents, principalLeft: p.closingCents, interestCharged: i.activity.chargedCents, interestLeft: i.closingCents }; };
    const january = month('2027-01-01', '2027-01-31');
    assert.deepEqual([january.forgiven, january.principalLeft, january.interestLeft], [499, 0, 0], 'January: forgiven, principal left, interest left');
    assert.deepEqual(month('2027-02-01', '2027-02-28'), { forgiven: 0, principalLeft: 0, interestCharged: 0, interestLeft: 0 }, 'February');
  });

  test(`control: ${model}, $5.01 short stays open and is late from January 2`, () => {
    const last = lastPayment(model, LAST, 501);
    assert.deepEqual([look(model, LAST, last).owed, look(model, '2027-01-11', last).daysLate], [501, 10]);
  });

  test(`control: ${model}, the last payment bounces on January 8: the loan is open again with the whole bill`, () => {
    const back = look(model, '2027-01-08', lastPayment(model, LAST, 499, { returnedDate: '2027-01-08' }));
    assert.deepEqual([back.closed, back.writtenOff, back.owed], [false, 0, owedOn(model, '2027-01-08')]);
  });
}
