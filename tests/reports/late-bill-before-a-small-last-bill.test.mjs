// AMORTIZED: a borrower pays a late bill in full and is still shown late, because little principal is left for the last bill.
// $10,000 at 12%, 12 months from 2026-01-01, 30/360, $888.49 on the 1st. February and March are paid on time.
// On March 1 the borrower pays $7,560.80 extra to principal. $854.34 is left: $804.34 in April's bill and $50.00 in May's, the last one.
// Run: node --test late-bill-before-a-small-last-bill.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = c => (c < 0 ? '-$' : '$') + (Math.abs(c) / 100).toFixed(2);
const plus = (day, n) => new Date(Date.parse(day) + n * 864e5).toISOString().slice(0, 10);
const TERMS = { id: 'L', name: 'L', billingModel: 'AMORTIZED', convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO' };
const LOAN = { ...TERMS, startDate: '2026-01-01', principalCents: 1000000, annualRatePct: 12, termMonths: 12, contractPaymentCents: 88849 };
const pay = (effectiveDate, amountCents, more = {}) => ({ id: `${effectiveDate}/${amountCents}`, effectiveDate, amountCents, ...more });
const seen = (loan, deposits, snapshotDate) => tp.evaluateServicingLoan({ ...loan, deposits: deposits.filter(p => p.effectiveDate <= snapshotDate), snapshotDate });
const open = r => r.bills.filter(b => b.remainingDueCents > 0);
const near = (got, right, what) => assert.ok(Math.abs(got - right) <= 2, `${what}: ${usd(got)}, right is ${usd(right)}`);
const notLate = (r, what) => assert.ok(r.summary.totalPastDueCents === 0 && r.highlights.daysPastDue === 0, `${what}: ${usd(r.summary.totalPastDueCents)} past due and ${r.highlights.daysPastDue} days late, right is $0.00 and 0`);
const paidSoFar = extra => [pay('2026-02-01', 88849), pay('2026-03-01', 88849), pay('2026-03-01', extra, { applyTo: ['PRINCIPAL'] })];

for (const [extra, left] of [[756080, '$50.00'], [750000, '$110.80']]) {
  for (const day of ['2026-04-02', '2026-04-14', '2026-04-28']) test(`${left} of principal is left for May, April's bill is paid in full on ${day}: the borrower isn't late any more`, () => {
    const bill = open(seen(LOAN, paidSoFar(extra), day))[0], all = [...paidSoFar(extra), pay(day, bill.remainingDueCents)];
    assert.equal(bill.dueDate, '2026-04-01');
    notLate(seen(LOAN, all, day), `${usd(bill.remainingDueCents)} asked and paid, seen on ${day}`);
    notLate(seen(LOAN, all, '2026-05-01'), `${usd(bill.remainingDueCents)} asked and paid, seen on 2026-05-01`);
  });
  test(`${left} of principal is left for May: it costs the same, whenever April's bill is paid`, () => {
    const may = day => seen(LOAN, [...paidSoFar(extra), pay(day, 88849)], '2026-05-01').summary.payoffQuoteCents;
    for (const day of ['2026-04-02', '2026-04-14', '2026-04-28']) assert.ok(Math.abs(may(day) - may('2026-04-01')) <= 2, `owed on May 1: ${usd(may('2026-04-01'))} if April's bill is paid on 2026-04-01, but ${usd(may(day))} if it is paid on ${day}`);
  });
  test(`${left} of principal is left for May: a hand-over on April 1, after April's bill is paid, doesn't change the last bill`, () => {
    const all = [...paidSoFar(extra), pay('2026-04-01', 88849)], s = seen(LOAN, all, '2026-04-01').closingSnapshot;
    const next = { ...TERMS, startDate: '2026-04-01', principalCents: s.principalCents, annualRatePct: 12, termMonths: s.paymentsLeft, contractPaymentCents: s.regularPaymentCents, opening: s };
    const one = seen(LOAN, all, '2026-05-01').summary.payoffQuoteCents, two = seen(next, [], '2026-05-01').summary.payoffQuoteCents;
    assert.ok(Math.abs(one - two) <= 2, `owed on May 1: ${usd(one)} in one piece, but ${usd(two)} after the hand-over`);
  });
  test(`${left} of principal is left for May: paying both open bills as listed closes the loan`, () => {
    const before = paidSoFar(extra), listed = open(seen(LOAN, before, '2026-04-14'));
    const all = [...before, pay('2026-04-14', listed[0].remainingDueCents), pay('2026-05-01', listed[1].remainingDueCents)];
    near(seen(LOAN, all, '2026-05-01').summary.payoffQuoteCents, 0, `still owed after ${listed.map(b => usd(b.remainingDueCents)).join(' and ')}`);
  });
}

test('two late bills are paid in full on one day', () => {
  // 22.03%, 23 months, $536.94. $7,300.00 on February 1 and $2,700.00 on June 1, everything above the bills goes to principal.
  const loan = { ...TERMS, startDate: '2026-01-01', principalCents: 1000000, annualRatePct: 22.03, termMonths: 23, convertExcessToPrincipal: true };
  const before = [pay('2026-02-01', 730000), pay('2026-06-01', 270000)], [july, august] = open(seen(loan, before, '2026-08-14'));
  assert.deepEqual([july.dueDate, august.dueDate], ['2026-07-01', '2026-08-01']);
  const both = july.remainingDueCents + august.remainingDueCents;
  notLate(seen(loan, [...before, pay('2026-08-14', both)], '2026-08-31'), `${usd(both)} asked and paid on 2026-08-14, seen on 2026-08-31`);
});

// Random loans: extra principal leaves a small last bill, the bill before it is paid in full 1 to 25 days late.
let state = 20261224;
const rnd = n => { state = (Math.imul(state, 1103515245) + 12345) >>> 0; return (state >>> 8) % n; };
for (const [name, share] of [['less principal than interest', () => 0.05 + rnd(80) / 100], ['more principal than interest', () => 1.5 + rnd(200) / 100]]) test(`200 random loans, ${name} in the last bill`, () => {
  const wrong = [];
  for (let i = 0; i < 200; i++) {
    const loan = { ...TERMS, startDate: plus('2025-01-01', rnd(330)).slice(0, 8) + String(1 + rnd(28)).padStart(2, '0'), principalCents: (20 + rnd(280)) * 10000, annualRatePct: (900 + rnd(1500)) / 100, termMonths: [12, 18, 24][rnd(3)] };
    const plan = tp.evaluateServicingLoan({ ...loan, snapshotDate: loan.startDate }); loan.contractPaymentCents = plan.summary.regularPaymentCents;
    const [first, second, third, last] = plan.bills, extra = second.closingBalanceCents - third.scheduledPrincipalCents - Math.round(last.scheduledInterestCents * share());
    const before = [first, second].map(b => pay(b.dueDate, loan.contractPaymentCents)).concat(pay(second.dueDate, extra, { applyTo: ['PRINCIPAL'] })), late = plus(third.dueDate, 1 + rnd(25));
    const end = day => seen(loan, [...before, pay(day, loan.contractPaymentCents)], last.dueDate), a = end(third.dueDate), b = end(late);
    if (b.summary.totalPastDueCents !== 0 || Math.abs(b.summary.payoffQuoteCents - a.summary.payoffQuoteCents) > 2) wrong.push(`${usd(loan.principalCents)} at ${loan.annualRatePct}% from ${loan.startDate}, ${usd(extra)} extra on ${second.dueDate}, the bill of ${third.dueDate} paid in full on ${late}: ${usd(b.summary.totalPastDueCents)} past due on ${last.dueDate}, ${usd(b.summary.payoffQuoteCents)} owed in all. On time it is $0.00 and ${usd(a.summary.payoffQuoteCents)}`);
  }
  assert.equal(wrong.length, 0, `${wrong.length} of 200, for example ${wrong[0]}`);
});
