// An interest credit (a negative interestAdjustments entry) on a loan that is nearly paid off.
// AMORTIZED: the payoff knows the credit, but the listed bill doesn't, so whoever pays the list pays the credit back. A credit from before the payment can leave
// a part of an overdue bill past due although everything that was due has been paid. And the certificate fails on right numbers.
// DAILY_SIMPLE_INTEREST and MONTHLY_ON_BALANCE: a few cents on the listed bill when the credit is larger than the interest so far.
// $10,000.00 at 12% for 4 months from January 1, 2026, THIRTY_360, $2,562.81 a month. The bills of February 1 and March 1 are paid on time.
// On April 15 the borrower pays the overdue bill of April 1 and nearly all of the last one.
// All loans made up.  Run:  node --test an-interest-credit-near-the-end.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = (c) => `$${(c / 100).toFixed(2)}`;
const pay = (effectiveDate, amountCents) => ({ id: `P${effectiveDate}`, effectiveDate, amountCents }), credit = (effectiveDate, cents) => ({ id: `C${effectiveDate}`, effectiveDate, amountCents: -cents });
const LOAN = (more = {}) => ({ id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 4, billingModel: 'AMORTIZED', convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP',
  deposits: [pay('2026-02-01', 256_281), pay('2026-03-01', 256_281)], interestAdjustments: [], ...more });
/** The loan as it is known on `day`. */
const known = (loan, day) => ({ ...loan, snapshotDate: day, deposits: loan.deposits.filter((d) => d.effectiveDate <= day), interestAdjustments: loan.interestAdjustments.filter((a) => a.effectiveDate <= day) });
const run = (loan, day) => tp.evaluateServicingLoan(known(loan, day));
const owed = (loan, day) => run(loan, day).summary.payoffQuoteCents, open = (loan, day) => run(loan, day).bills.filter((b) => b.remainingDueCents > 0).map((b) => `${b.dueDate} ${usd(b.remainingDueCents)}`);
const failed = (loan, day) => { const c = tp.certifyServicingLoan(known(loan, day)); return c.status === 'CERTIFIED' ? '' : c.invariants.filter((x) => !x.passed).map((x) => x.detail).join(' '); };
/** What is owed or left over once every open bill has been paid on its due date as `day` lists it (overdue ones on `day`). */
function afterTheList(loan, day) {
  const bills = run(loan, day).bills.filter((b) => b.remainingDueCents > 0), last = bills.map((b) => b.dueDate).concat(day).sort().at(-1);
  const r = run({ ...loan, deposits: [...loan.deposits, ...bills.map((b) => ({ ...pay(b.dueDate > day ? b.dueDate : day, b.remainingDueCents), id: `B${b.dueDate}` }))] }, last).summary;
  return { owed: r.payoffQuoteCents, over: r.unallocatedOverpaymentCents - run(loan, day).summary.unallocatedOverpaymentCents };
}
/** The loan with `leftCents` left of the payoff after the payment on `day`. */
const nearlyPaid = (loan, day, leftCents) => ({ ...loan, deposits: [...loan.deposits, pay(day, owed(loan, day) - leftCents)] });

for (const [left, cents, payoff, listed] of [[5_000, 200, '$48.08', '$48.27'], [5_000, 1_000, '$40.08', '$40.27'], [5_000, 4_000, '$10.08', '$10.27'], [2_500, 2_000, '$5.04', '$5.13'], [1_000, 200, '$8.02', '$8.05']]) {
  test(`AMORTIZED: ${usd(left)} left on April 15, ${usd(cents)} credited on April 16: the bill of May 1 asks for ${listed}`, () => {
    const loan = nearlyPaid(LOAN({ interestAdjustments: [credit('2026-04-16', cents)] }), '2026-04-15', left);
    assert.equal(usd(owed(loan, '2026-04-20')), payoff);
    assert.deepEqual(open(loan, '2026-04-20'), [`2026-05-01 ${listed}`]);
    assert.deepEqual(afterTheList(loan, '2026-04-20'), { owed: 0, over: 0 });
    for (const day of ['2026-04-16', '2026-04-20', '2026-05-01']) assert.equal(failed(loan, day), '', day);
  });
}
test('AMORTIZED: $40.00 credited on April 5, on April 15 all but $10.00 is paid: nothing is past due any more', () => {
  const loan = nearlyPaid(LOAN({ interestAdjustments: [credit('2026-04-05', 4_000)] }), '2026-04-15', 1_000), r = run(loan, '2026-04-20');
  assert.equal(usd(r.summary.payoffQuoteCents), '$10.02'); assert.equal(usd(r.summary.totalPastDueCents), '$0.00'); assert.equal(r.highlights.daysPastDue, 0);
  assert.deepEqual(open(loan, '2026-04-20'), ['2026-05-01 $10.05']); assert.equal(failed(loan, '2026-04-20'), '');
});
test('AMORTIZED: whoever has paid everything that was due is not past due, whatever was credited before', () => {
  const wrong = [];
  for (const termMonths of [4, 12]) for (const left of [100, 1_000, 2_500, 5_000, 10_000]) for (const cents of [200, 1_000, 4_000, 6_000]) for (const on of ['2026-04-05', '2026-04-15']) {
    const base = LOAN({ termMonths, interestAdjustments: [credit(on, cents)] }), level = run({ ...base, deposits: [] }, '2026-01-01').bills[0].totalDueCents;
    const loan = nearlyPaid({ ...base, deposits: [pay('2026-02-01', level), pay('2026-03-01', level)] }, '2026-04-15', left), due = run(loan, '2026-04-20').summary.totalPastDueCents;
    if (due) wrong.push(`${termMonths} months, ${usd(left)} left, ${usd(cents)} credited on ${on}: ${usd(due)} past due`);
  }
  assert.deepEqual(wrong, []);
});
test('AMORTIZED: with a credit before, on or after the day of the payment, paying the list closes the loan and every look is certified', () => {
  const wrong = [];
  for (const left of [0, 100, 1_000, 2_500, 5_000, 10_000]) for (const cents of [200, 1_000, 4_000]) for (const [paid, on] of [['2026-04-15', '2026-04-10'], ['2026-04-15', '2026-04-15'], ['2026-04-15', '2026-04-16'], ['2026-04-01', '2026-04-01']]) {
    const loan = nearlyPaid(LOAN({ interestAdjustments: [credit(on, cents)] }), paid, left);
    for (const day of [on, '2026-04-20', '2026-05-01']) {
      if (day < paid) continue;
      const after = afterTheList(loan, day), why = failed(loan, day);
      if (after.owed || after.over || why) wrong.push(`${usd(left)} left on ${paid}, ${usd(cents)} credited on ${on}, seen on ${day}: ${usd(after.owed)} owed, ${usd(after.over)} over after the list. ${why}`);
    }
  }
  assert.deepEqual(wrong, []);
});
for (const billingModel of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE']) test(`${billingModel}: $25.00 is left after the last bill, $5.00 credited on October 10: the bill of November 1 asks for $20.25`, () => {
  // Agreed payment $1,200.00: nine bills. A $25.00 fee from September 15 takes its part of the last payment.
  const months = ['02', '03', '04', '05', '06', '07', '08', '09'], loan = LOAN({ billingModel, termMonths: 12, contractPaymentCents: 120_000, fees: [{ id: 'F', effectiveDate: '2026-09-15', amountCents: 2_500, kind: 'RETURNED_PAYMENT' }],
    deposits: [...months.map((m) => pay(`2026-${m}-01`, 120_000)), pay('2026-10-01', 89_463)], interestAdjustments: [credit('2026-10-10', 500)] });
  for (const day of ['2026-10-10', '2026-10-12', '2026-10-31']) { assert.deepEqual(open(loan, day), ['2026-11-01 $20.25'], day); assert.deepEqual(afterTheList(loan, day), { owed: 0, over: 0 }); assert.equal(failed(loan, day), '', day); }
});
test('the certificate, AMORTIZED: a late fee took $25.00, so $25.00 is left after the last due date, and $2.00 is credited on May 20: $23.16 is right', () => {
  const loan = LOAN({ fees: [{ id: 'F', effectiveDate: '2026-02-12', amountCents: 2_500, kind: 'LATE' }], deposits: [pay('2026-02-20', 256_281), pay('2026-03-01', 256_281), pay('2026-04-01', 256_281), pay('2026-05-01', 256_281)], interestAdjustments: [credit('2026-05-20', 200)] });
  assert.equal(usd(owed(loan, '2026-05-20')), '$23.16'); assert.equal(failed(loan, '2026-05-20'), '');
});
test('the certificate, AMORTIZED: a due bill that is paid in part, no fees, and $2.00 credited after it', () => {
  // $17,600.00 at 6% for 6 months from April 1, 2026, ACTUAL_360, early payment window of 15 days. The payments are up to $10.00 more or less than the bills.
  const loan = LOAN({ startDate: '2026-04-01', principalCents: 1_760_000, annualRatePct: 6, termMonths: 6, convention: 'ACTUAL_360', contractPaymentCents: 343_356, earlyPaymentWindowDays: 15,
    deposits: [pay('2026-05-13', 343_356), pay('2026-06-01', 344_356), pay('2026-07-01', 343_356), pay('2026-08-01', 342_356), pay('2026-08-14', 343_456)], interestAdjustments: [credit('2026-08-23', 200)] });
  assert.equal(usd(owed(loan, '2026-10-01')), '$708.98'); assert.equal(usd(owed(loan, '2026-10-02')), '$709.10');
  for (const day of ['2026-09-10', '2026-10-01', '2026-10-02']) assert.equal(failed(loan, day), '', day);
});

for (const on of ['2026-04-05', '2026-04-20']) test(`the certificate, AMORTIZED: the loan is paid off on April 15, $2.00 credited on ${on}, a fee of $10.00 on April 25: $10.00 is right`, () => {
  const loan = { ...nearlyPaid(LOAN({ interestAdjustments: [credit(on, 200)] }), '2026-04-15', 0), fees: [{ id: 'F', effectiveDate: '2026-04-25', amountCents: 1_000, kind: 'OTHER' }] };
  for (const day of ['2026-04-26', '2026-05-20']) { assert.equal(usd(owed(loan, day)), '$10.00', day); assert.equal(failed(loan, day), '', day); }
});

// These pass on 0.24.0 already and have to stay as they are.
test('AMORTIZED: with $100.00 or more left the payment is an ordinary one, and the list knows the credit', () => {
  for (const left of [10_000, 30_000, 100_000]) for (const cents of [200, 1_000, 4_000]) {
    const loan = nearlyPaid(LOAN({ interestAdjustments: [credit('2026-04-16', cents)] }), '2026-04-15', left);
    for (const day of ['2026-04-16', '2026-04-20', '2026-05-01']) { assert.deepEqual(afterTheList(loan, day), { owed: 0, over: 0 }, `${usd(left)} ${day}`); assert.equal(failed(loan, day), '', `${usd(left)} ${day}`); }
  }
});
test('AMORTIZED: without a credit the listed bill after the same payments is right', () => {
  for (const left of [1_000, 2_500, 5_000]) { const loan = nearlyPaid(LOAN(), '2026-04-15', left); assert.deepEqual(afterTheList(loan, '2026-04-20'), { owed: 0, over: 0 }); assert.equal(failed(loan, '2026-04-20'), ''); }
});
for (const billingModel of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) test(`${billingModel}: a credit on a loan with bills still to come lowers the payoff by the credit, and the list closes the loan`, () => {
  const loan = LOAN({ billingModel, termMonths: 12, deposits: ['02', '03', '04'].map((m) => pay(`2026-${m}-01`, 88_849)) }), day = '2026-04-20', credited = { ...loan, interestAdjustments: [credit('2026-04-16', 1_000)] };
  assert.equal(owed(loan, day) - owed(credited, day), 1_000); assert.deepEqual(afterTheList(credited, day), { owed: 0, over: 0 }); assert.equal(failed(credited, day), '');
});
