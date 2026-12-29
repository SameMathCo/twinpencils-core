// AMORTIZED, a loan that had a late fee (or added interest): the last bill is paid some days early, or everything that is past due is paid at once.
// 1. The payment is taken for an ordinary payment of one bill, although no later bill is left. So the interest that was paid ahead is charged again.
// 2. After two late fees a part of the payment is "left over" while principal is still owed.
// 3. The listed bill does not close the loan, and the certificate fails.
// $10,000.00 at 12% for 4 months from January 1, 2026, THIRTY_360, $2,562.81 a month. The bill of March 1 is paid on March 20, so there is a late fee of $25.00.
// All loans made up.  Run:  node --test the-last-bill-paid-early-after-a-late-fee.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = (c) => `$${(c / 100).toFixed(2)}`, BILL = 256_281;
const pay = (effectiveDate, amountCents) => ({ id: `P${effectiveDate}`, effectiveDate, amountCents }), late = (effectiveDate, amountCents = 2_500) => ({ id: `F${effectiveDate}`, effectiveDate, amountCents, kind: 'LATE' });
const LOAN = (more = {}) => ({ id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 4, billingModel: 'AMORTIZED', convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP',
  fees: [late('2026-03-12')], deposits: [pay('2026-02-01', BILL), pay('2026-03-20', BILL), pay('2026-04-01', BILL)], ...more });
const TWO_FEES = { fees: [late('2026-02-12'), late('2026-03-12')] };
const paid = (loan, day, cents) => ({ ...loan, deposits: [...loan.deposits, pay(day, cents)] });
/** The loan as it is known on `day`. */
const known = (loan, day) => {
  const out = { ...loan, snapshotDate: day };
  for (const k of ['deposits', 'fees', 'changes', 'balanceModifications', 'interestAdjustments']) if (out[k]) out[k] = out[k].filter((x) => x.effectiveDate <= day);
  return out;
};
const run = (loan, day) => tp.evaluateServicingLoan(known(loan, day));
const owed = (loan, day) => run(loan, day).summary.payoffQuoteCents, over = (loan, day) => run(loan, day).summary.unallocatedOverpaymentCents;
const open = (loan, day) => run(loan, day).bills.filter((b) => b.remainingDueCents > 0).map((b) => `${b.dueDate} ${usd(b.remainingDueCents)}`);
const failed = (loan, day) => { const c = tp.certifyServicingLoan(known(loan, day)); return c.status === 'CERTIFIED' ? '' : c.invariants.filter((x) => !x.passed).map((x) => x.detail).join(' '); };
/** What is owed or left over once every open bill has been paid on its due date as `day` lists it. */
function afterTheList(loan, day) {
  const bills = run(loan, day).bills.filter((b) => b.remainingDueCents > 0), last = bills.map((b) => b.dueDate).concat(day).sort().at(-1);
  const r = run({ ...loan, deposits: [...loan.deposits, ...bills.map((b) => ({ ...pay(b.dueDate, b.remainingDueCents), id: `B${b.dueDate}` }))] }, last).summary;
  return { owed: r.payoffQuoteCents, over: r.unallocatedOverpaymentCents - over(loan, day) };
}
/** Interest on `cents` for `days` days of a 360-day year. */
const interest = (cents, rate, days) => Math.round((cents * rate * days) / 36_000);
const DAYS = [['2026-04-21', 20], ['2026-04-22', 21], ['2026-04-30', 29], ['2026-05-01', 30]]; // days since April 1

// 1. One late fee. $2,579.36 would pay the loan off on April 21, and the borrower pays the bill's $2,562.81: $16.55 is left, and only that bears interest.
for (const [how, more] of [['a late fee of $25.00', {}], ['the same late fee from a lateFeeRule', { fees: [], lateFeeRule: { graceDays: 10, calculation: { mode: 'FLAT_CENTS', flatCents: 2_500 }, applyToLoan: true } }]]) {
  test(`${how}: after $2,562.81 on April 21, $16.55 is owed, and $16.61 on May 1`, () => {
    assert.equal(usd(owed(LOAN(more), '2026-04-21')), '$2579.36');
    const loan = paid(LOAN(more), '2026-04-21', BILL);
    for (const [day, n] of DAYS) assert.equal(usd(owed(loan, day)), usd(1_655 + interest(1_655, 12, n - 20)), day);
  });
  test(`${how}: from April 21 to May 1 the last bill asks for $16.61, that closes the loan, and every day is certified`, () => {
    const loan = paid(LOAN(more), '2026-04-21', BILL);
    for (const [day] of DAYS) { assert.deepEqual(open(loan, day), ['2026-05-01 $16.61'], day); assert.deepEqual(afterTheList(loan, day), { owed: 0, over: 0 }, day); assert.equal(failed(loan, day), '', day); }
  });
}
test('$10.00 of interest added in January instead of a late fee: $1.55 is left on April 21, and $1.56 closes the loan on May 1', () => {
  const loan = paid(LOAN({ fees: [], interestAdjustments: [{ id: 'A', effectiveDate: '2026-01-16', amountCents: 1_000 }], deposits: ['2026-02-01', '2026-03-01', '2026-04-01'].map((d) => pay(d, BILL)) }), '2026-04-21', BILL);
  for (const [day, n] of DAYS) { assert.equal(usd(owed(loan, day)), usd(155 + interest(155, 12, n - 20)), day); assert.deepEqual(open(loan, day), ['2026-05-01 $1.56'], day); assert.equal(failed(loan, day), '', day); }
});

// 2. Two late fees: $2,587.44 of principal is owed on April 21, more than the payment. So it is an ordinary payment. It pays the bill with its $25.37 of interest
// for the whole month, and the rest is principal. The interest paid ahead lowers the payoff until it is earned on May 1.
const aheadOwed = (principal, n) => principal - (2_537 - interest(253_744, 12, n));
for (const [cents, left] of [[BILL, 5_000], [257_000, 4_281], [258_743, 2_538]]) {
  test(`two late fees, ${usd(cents)} on April 21: nothing is left over, ${usd(left)} is owed on May 1 and listed until then`, () => {
    const loan = paid(LOAN(TWO_FEES), '2026-04-21', cents);
    for (const [day, n] of DAYS) {
      assert.equal(usd(over(loan, day)), '$0.00', day); assert.equal(usd(owed(loan, day)), usd(aheadOwed(left, n)), day);
      assert.deepEqual(open(loan, day), [`2026-05-01 ${usd(left)}`], day); assert.deepEqual(afterTheList(loan, day), { owed: 0, over: 0 }, day); assert.equal(failed(loan, day), '', day);
    }
  });
}
test('two late fees: one cent more on April 21 lowers what is owed by one cent, whatever is paid', () => {
  const wrong = [];
  for (let cents = 255_600; cents <= 260_400; cents += 40) for (const c of [cents, 256_280, 258_743]) {
    const [a, b] = [c, c + 1].map((x) => owed(paid(LOAN(TWO_FEES), '2026-04-21', x), '2026-04-21'));
    if (a - b !== 1) wrong.push(`${usd(c)}: ${usd(a)} is owed, with one cent more ${usd(b)}`);
  }
  assert.deepEqual([...new Set(wrong)], []);
});
test('one late fee of $100.00: $2,637.43 on April 21 leaves nothing over, $16.93 is owed, and $25.38 closes the loan on May 1', () => {
  const loan = paid(LOAN({ fees: [late('2026-03-12', 10_000)] }), '2026-04-21', 263_743);
  assert.equal(usd(over(loan, '2026-04-21')), '$0.00'); assert.equal(usd(owed(loan, '2026-04-21')), '$16.93'); assert.deepEqual(open(loan, '2026-04-21'), ['2026-05-01 $25.38']);
  assert.deepEqual(afterTheList(loan, '2026-04-21'), { owed: 0, over: 0 });
});
test('two late fees, $2,562.81 on April 21: a write-down of $10.00 on April 25 lowers what is owed by $10.00', () => {
  const loan = paid(LOAN(TWO_FEES), '2026-04-21', BILL), less = { ...loan, balanceModifications: [{ id: 'W', effectiveDate: '2026-04-25', amountCents: -1_000 }] };
  assert.equal(usd(owed(loan, '2026-04-25')), '$44.93'); assert.equal(usd(owed(less, '2026-04-25')), '$34.93');
});
test('two late fees, $2,562.81 on April 21: a lower rate from April 25 on does not change what is owed that day', () => {
  const loan = paid(LOAN(TWO_FEES), '2026-04-21', BILL);
  for (const payment of ['KEEP', 'RECALCULATE']) assert.equal(usd(owed({ ...loan, changes: [{ type: 'RATE', id: 'R', effectiveDate: '2026-04-25', annualRatePct: 6, payment }] }, '2026-04-25')), '$44.93', payment);
});
test('both last bills in one payment, $5,130.00 on March 21 after a late fee of $100.00: $95.62 is owed on May 1, and that is what the list asks for', () => {
  const loan = paid(LOAN({ fees: [late('2026-03-12', 10_000)], deposits: [pay('2026-02-01', BILL), pay('2026-03-20', BILL)] }), '2026-03-21', 513_000);
  assert.equal(usd(over(loan, '2026-03-21')), '$0.00');
  for (const [day, want] of [['2026-03-21', '$53.42'], ['2026-04-01', '$70.25'], ['2026-04-15', '$82.09'], ['2026-05-01', '$95.62']]) {
    assert.equal(usd(owed(loan, day)), want, day); assert.deepEqual(open(loan, day), ['2026-05-01 $95.62'], day); assert.deepEqual(afterTheList(loan, day), { owed: 0, over: 0 }, day); assert.equal(failed(loan, day), '', day);
  }
});
test('bills twice a month, $1,000.00 at 12%, ACTUAL_ACTUAL_ICMA, $10.00 of interest added: no $0.07 is left over while $9.93 is owed', () => {
  const loan = { ...LOAN(), startDate: '2025-12-13', principalCents: 100_000, paymentFrequency: 'SEMI_MONTHLY', convention: 'ACTUAL_ACTUAL_ICMA', fees: [], interestAdjustments: [{ id: 'A', effectiveDate: '2026-01-03', amountCents: 1_000 }],
    deposits: ['2025-12-28', '2025-12-28', '2026-01-13', '2026-02-06'].map((d, i) => ({ ...pay(d, 25_313), id: `P${i}` })) };
  assert.equal(usd(over(loan, '2026-02-06')), '$0.00'); assert.equal(usd(owed(loan, '2026-02-13')), '$9.93');
  for (const day of ['2026-02-06', '2026-02-12']) { assert.deepEqual(open(loan, day), ['2026-02-13 $9.93'], day); assert.deepEqual(afterTheList(loan, day), { owed: 0, over: 0 }, day); assert.equal(failed(loan, day), '', day); }
});

// 3. Everything that is past due, paid at once. The overdue bills hold all that is left of the loan but the $50.00 a late fee took out of the April payment. ADR 0005: that is a
// near payoff, and what is left bears interest by the day. With the late fee still unpaid 0.24.0 already does it that way.
for (const [rate, agreed, past] of [[12, 119_946, 449_753], [18, 123_768, 455_322], [29.99, 131_601, 465_194]]) test(`bills that end early, ${rate}%: once everything past due is paid, the last $50.00 bears interest by the day, certified`, () => {
  for (const [on, n] of [['2026-12-05', 5], ['2026-12-15', 15]]) {
    const loan = paid(LOAN({ annualRatePct: rate, termMonths: 12, contractPaymentCents: agreed, earlyPaymentWindowDays: 0, fees: [late('2026-03-12', 5_000)], deposits: ['02', '03', '04', '05', '06'].map((m) => pay(`2026-${m}-01`, agreed)) }), on, past);
    const atTheEnd = 5_000 + interest(5_000, rate, 31 - n);
    for (const [day, d] of [[on, n], ['2026-12-20', 20], ['2026-12-28', 28], ['2027-01-01', 31]]) {
      assert.equal(usd(owed(loan, day)), usd(5_000 + interest(5_000, rate, d - n)), `paid on ${on}, seen on ${day}`); assert.deepEqual(open(loan, day), [`2027-01-01 ${usd(atTheEnd)}`], day); assert.equal(failed(loan, day), '', day);
    }
  }
});

test('the rule for all of them: nothing is left over while something is owed, whoever pays the list closes the loan, and every look is certified', () => {
  const wrong = [];
  for (const annualRatePct of [6, 12, 29.99]) for (const fees of [[2_500], [2_500, 2_500], [5_000, 10_000], [1_500, 1_500, 1_500]]) for (const on of ['2026-04-06', '2026-04-21', '2026-04-30']) for (const part of [0, 0.3, 0.7, 0.99, 1]) {
    const base = LOAN({ annualRatePct, fees: fees.map((c, i) => late(['2026-03-12', '2026-02-12', '2026-03-28'][i], c)), deposits: [] }), bill = run(base, '2026-01-01').bills[0].totalDueCents;
    const three = { ...base, deposits: [pay('2026-02-01', bill), pay('2026-03-20', bill), pay('2026-04-01', bill)] }, extra = Math.round(part * fees.reduce((a, b) => a + b));
    const loan = paid(three, on, bill + extra);
    for (const day of [on, '2026-05-01']) {
      const s = run(loan, day).summary, after = afterTheList(loan, day), why = failed(loan, day);
      if ((s.unallocatedOverpaymentCents && s.payoffQuoteCents) || after.owed || after.over || why) wrong.push(`${annualRatePct}%, fees ${fees.map(usd).join(' and ')}, ${usd(bill + extra)} on ${on}, seen on ${day}: ${usd(s.payoffQuoteCents)} owed, ${usd(s.unallocatedOverpaymentCents)} over; after the list ${usd(after.owed)} owed. ${why}`);
    }
  }
  assert.deepEqual(wrong, []);
});

// These pass on 0.24.0 already and have to stay as they are.
test('the last bill paid on its due date: $25.00 is left after one late fee, and nothing after $2,587.81', () => {
  assert.equal(usd(owed(paid(LOAN(), '2026-05-01', BILL), '2026-05-01')), '$25.00');
  assert.equal(usd(owed(paid(LOAN(), '2026-05-01', 258_781), '2026-05-01')), '$0.00');
});
test('no late fee: $2,562.81 on April 21 pays the loan off with $8.45 left over', () => {
  const loan = paid(LOAN({ fees: [], deposits: ['2026-02-01', '2026-03-01', '2026-04-01'].map((d) => pay(d, BILL)) }), '2026-04-21', BILL);
  assert.equal(usd(owed(loan, '2026-04-21')), '$0.00'); assert.equal(usd(over(loan, '2026-04-21')), '$8.45');
});
test('two late fees: $2,562.80 on April 21, one cent less than the bill, leaves $50.01 for May 1, and $2,587.44 is a near payoff that leaves $16.92', () => {
  assert.deepEqual(open(paid(LOAN(TWO_FEES), '2026-04-21', 256_280), '2026-04-21'), ['2026-05-01 $50.01']);
  const near = paid(LOAN(TWO_FEES), '2026-04-21', 258_744); assert.equal(usd(owed(near, '2026-04-21')), '$16.92'); assert.deepEqual(open(near, '2026-04-21'), ['2026-05-01 $16.98']);
});
test('a longer term agreed on the day of the payment: the payment comes first, as an ordinary one (ADR 0011), and $43.06 is left', () => {
  const loan = { ...LOAN(), startDate: '2026-01-15', principalCents: 1_220_000, annualRatePct: 29.99, termMonths: 3, convention: 'ACTUAL_365', fees: [late('2026-02-21', 5_000)], deposits: [pay('2026-02-15', 426_880), pay('2026-03-15', 427_599), pay('2026-04-22', 426_879)],
    changes: [{ type: 'TERM', id: 'T', effectiveDate: '2026-04-22', addPayments: 2, payment: 'KEEP' }] };
  assert.equal(usd(owed(loan, '2026-04-22')), '$43.06'); assert.deepEqual(open(loan, '2026-04-22'), ['2026-05-15 $43.87']); assert.equal(failed(loan, '2026-04-22'), '');
});
