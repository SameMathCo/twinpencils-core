// A borrower pays the next bill early (or just $1.00 of it). A few days later the lender forgives $1,000.00, or sets it aside.
// AMORTIZED: paying early saves no interest, so the loan must owe the same as one that pays every bill on its due date.
// $10,000 at 12%, 12 months from 2026-01-01, 30/360, $888.49 on the 1st. February and March are paid on time, so $8,415.14 is left.
// Right, by hand: March costs $25.25 on $8,415.14 (9 days) and $51.91 on $7,415.14 (21 days), together $77.16. 0.14.0 charges $84.15, or more.
// Run: node --test forgiven-after-paying-ahead.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = c => (c < 0 ? '-$' : '$') + (Math.abs(c) / 100).toFixed(2);
const plus = (day, n) => new Date(Date.parse(day) + n * 864e5).toISOString().slice(0, 10);
const TERMS = { convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO' };
const LOAN = { id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1000000, annualRatePct: 12, termMonths: 12, contractPaymentCents: 88849, billingModel: 'AMORTIZED', ...TERMS };
const DUE = ['2026-04-01', '2026-05-01', '2026-06-01', '2026-07-01', '2026-08-01', '2026-09-01'];
const pay = (day, amountCents) => ({ id: day + '/' + amountCents, effectiveDate: day, amountCents });
const ON_TIME = [pay('2026-02-01', 88849), pay('2026-03-01', 88849)];
const change = type => ({ changes: [{ id: 'C', type, effectiveDate: '2026-03-10', principalCents: 100000 }] });
const payoff = (loan, deposits, snapshotDate) => tp.evaluateServicingLoan({ ...loan, deposits: deposits.filter(p => p.effectiveDate <= snapshotDate), snapshotDate }).summary.payoffQuoteCents;
const near = (got, right, what) => assert.ok(Math.abs(got - right) <= 2, `${what}: ${usd(got)}, right is ${usd(right)}`);

for (const [type, aside] of [['FORGIVE', 0], ['SET_ASIDE', 100000]]) {
  const loan = { ...LOAN, ...change(type) };
  test(`${type}: April's bill is paid on March 5, $1,000.00 on March 10`, () => {
    const paid = [...ON_TIME, pay('2026-03-05', 88849)];
    near(payoff(loan, paid, '2026-03-20'), 657661 + aside, 'payoff on March 20'); // 7,415.14 + 25.25 + 24.72 (10 days) - 888.49
    near(payoff(loan, paid, '2026-04-01'), 660381 + aside, 'payoff on April 1'); //  7,415.14 + 77.16 - 888.49
    const april = tp.evaluateServicingLoan({ ...loan, deposits: paid, snapshotDate: '2026-04-01' }).bills[2];
    near(april.scheduledInterestCents, 7716, "interest on April's bill");
  });
  test(`${type}: $1.00 or $500.00 of April's bill is paid on March 10, the same day`, () => {
    for (const early of [100, 50000]) {
      const paid = [...ON_TIME, pay('2026-03-10', early), pay('2026-04-01', 88849 - early)];
      near(payoff(loan, paid, '2026-03-20'), 746510 + aside - early, `payoff on March 20 with ${usd(early)}`);
      near(payoff(loan, paid, '2026-04-01'), 660381 + aside, `payoff on April 1 with ${usd(early)}`);
    }
  });
  test(`${type}: three or six bills are paid ahead on March 5`, () => {
    for (const bills of [3, 6]) {
      const last = DUE[bills - 1], early = [...ON_TIME, pay('2026-03-05', 88849 * bills)], onTime = [...ON_TIME, ...DUE.slice(0, bills).map(d => pay(d, 88849))];
      near(payoff(loan, early, last), payoff(loan, onTime, last), `payoff on ${last}, ${bills} bills paid ahead`);
    }
  });
}

// The same $1,000.00 as a balance reduction. This is right today, and it gives the same numbers as above.
test('balanceModifications: the same money, one, three and six bills paid ahead', () => {
  const loan = { ...LOAN, balanceModifications: [{ id: 'C', effectiveDate: '2026-03-10', amountCents: -100000 }] };
  near(payoff(loan, [...ON_TIME, pay('2026-03-05', 88849)], '2026-03-20'), 657661, 'payoff on March 20');
  for (const bills of [1, 3, 6]) {
    const last = DUE[bills - 1], early = [...ON_TIME, pay('2026-03-05', 88849 * bills)], onTime = [...ON_TIME, ...DUE.slice(0, bills).map(d => pay(d, 88849))];
    near(payoff(loan, early, last), payoff(loan, onTime, last), `payoff on ${last}, ${bills} bills paid ahead`);
  }
});

// Random loans: a part of the next bill, or all of it, comes in early. Then principal is forgiven or set aside before that bill is due.
let state = 20261224;
const rnd = n => { state = (Math.imul(state, 1103515245) + 12345) >>> 0; return (state >>> 8) % n; };
for (const type of ['FORGIVE', 'SET_ASIDE', 'a balance reduction']) test(`100 random loans, ${type}`, () => {
  const wrong = [];
  for (let i = 0; i < 100; i++) {
    const startDate = plus('2025-01-01', rnd(330)).slice(0, 8) + String(1 + rnd(28)).padStart(2, '0');
    const plain = { id: 'L', name: 'L', startDate, principalCents: (20 + rnd(280)) * 10000, annualRatePct: (600 + rnd(1800)) / 100, termMonths: [9, 12, 24][rnd(3)], billingModel: 'AMORTIZED', ...TERMS };
    const plan = tp.evaluateServicingLoan({ ...plain, snapshotDate: startDate }), payment = plan.summary.regularPaymentCents, due = plan.bills.map(b => b.dueDate);
    const paid = plus(due[1], 1 + rnd(8)), on = plus(paid, 1 + rnd(10)), principalCents = Math.round(plain.principalCents * (3 + rnd(12)) / 100), part = Math.round(payment * (1 + rnd(100)) / 100);
    const what = type === 'a balance reduction' ? { balanceModifications: [{ id: 'C', effectiveDate: on, amountCents: -principalCents }] } : { changes: [{ id: 'C', type, effectiveDate: on, principalCents }] };
    const loan = { ...plain, contractPaymentCents: payment, ...what }, before = due.slice(0, 2).map(d => pay(d, payment));
    const right = payoff(loan, [...before, pay(due[2], payment)], due[2]), got = payoff(loan, [...before, pay(paid, part), ...(part < payment ? [pay(due[2], payment - part)] : [])], due[2]);
    if (Math.abs(got - right) > 2) wrong.push(`${usd(plain.principalCents)} at ${plain.annualRatePct}% from ${startDate}, ${usd(part)} of ${usd(payment)} paid ${paid}, ${usd(principalCents)} ${on}: payoff on ${due[2]} ${usd(got)}, right is ${usd(right)}`);
  }
  assert.equal(wrong.length, 0, `${wrong.length} of 100, for example ${wrong[0]}`);
});
