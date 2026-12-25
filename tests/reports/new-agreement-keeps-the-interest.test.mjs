// A new agreement (MODIFY) in the middle of a month: the interest since the last due date must follow `unpaidInterest`.
// $10,000 at 12%, 12 months from 2026-01-01, 30/360, $888.49 on the 1st. February and March are paid on time, so $8,415.14 is left.
// New agreement on March 10: 10 payments, first one on April 1. From March 1 to March 10 are 9 days, $25.25.
// Run: node --test new-agreement-keeps-the-interest.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
const usd = c => (c < 0 ? '-$' : '$') + (Math.abs(c) / 100).toFixed(2);
const plus = (day, n) => new Date(Date.parse(day) + n * 864e5).toISOString().slice(0, 10);
const TERMS = { convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO' };
const LOAN = {
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1000000, annualRatePct: 12, termMonths: 12, contractPaymentCents: 88849, ...TERMS,
  deposits: ['2026-02-01', '2026-03-01'].map(d => ({ id: d, effectiveDate: d, amountCents: 88849 })),
};
const agreement = unpaidInterest => ({ type: 'MODIFY', id: 'M', effectiveDate: '2026-03-10', firstDueDate: '2026-04-01', payments: 10, unpaidInterest });
const twoWeeks = { type: 'FREQUENCY', id: 'F', effectiveDate: '2026-03-10', paymentFrequency: 'BI_WEEKLY', firstDueDate: '2026-04-01' };
const seen = (loan, day) => tp.evaluateServicingLoan({ ...loan, deposits: loan.deposits.filter(p => p.effectiveDate <= day), snapshotDate: day });
const payoff = (loan, day) => seen(loan, day).summary.payoffQuoteCents;
const near = (got, right, what) => assert.ok(Math.abs(got - right) <= 2, `${what}: ${usd(got)}, right is ${usd(right)}`);

// Worked out by hand: 0.01 a month, 30 days in a month, April 1 is 30 days after March 1.
const DAYS = ['2026-03-09', '2026-03-10', '2026-03-31', '2026-04-01'];
const RIGHT = {
  KEEP: [843758, 844039, 849649, 849929], //             $25.25 stays owed, $8,415.14 earns interest from March 10 on
  ADD_TO_PRINCIPAL: [843758, 844039, 849666, 849947], // $25.25 becomes principal, $8,440.39 earns interest from March 10 on
  FORGIVE: [843758, 841514, 847124, 847405], //          $25.25 is given up on March 10
};

for (const billingModel of MODELS) for (const rule of Object.keys(RIGHT)) {
  test(`${billingModel}: unpaidInterest ${rule}`, () => {
    const loan = { ...LOAN, billingModel, changes: [agreement(rule)] };
    DAYS.forEach((day, k) => near(payoff(loan, day), RIGHT[rule][k], `payoff on ${day}`));
  });
}

for (const billingModel of MODELS) test(`${billingModel}: from one day to the next, the payoff never falls`, () => {
  const loan = { ...LOAN, billingModel, changes: [agreement('KEEP')] };
  for (let day = '2026-03-02'; day < '2026-04-20'; day = plus(day, 1)) {
    const today = payoff(loan, day), next = payoff(loan, plus(day, 1));
    assert.ok(next >= today, `payoff ${usd(today)} on ${day} and ${usd(next)} on ${plus(day, 1)}, and nobody paid`);
  }
});

for (const billingModel of MODELS) test(`${billingModel}: every two weeks from April 1 on, March still costs one month`, () => {
  const loan = { ...LOAN, billingModel, changes: [twoWeeks] };
  DAYS.forEach((day, k) => near(payoff(loan, day), RIGHT.KEEP[k], `payoff on ${day}`));
  const april = seen(loan, '2026-03-15').bills.find(b => b.dueDate === '2026-04-01');
  near(april.scheduledInterestCents, 8415, 'interest on the April 1 bill');
});

// The same on random loans. Interest is counted here in plain JavaScript, day by day, up to the first new due date.
const days360 = (a, b) => { const [y, m, d] = a.split('-').map(Number), [Y, M, D] = b.split('-').map(Number); return (Y - y) * 360 + (M - m) * 30 + Math.min(D, 30) - Math.min(d, 30); };
let state = 20261224;
const rnd = n => { state = (Math.imul(state, 1103515245) + 12345) >>> 0; return (state >>> 8) % n; };
for (const billingModel of MODELS) test(`${billingModel}: 200 random loans, all three rules`, () => {
  const wrong = [];
  for (let i = 0; i < 200; i++) {
    const startDate = plus('2025-01-01', rnd(330)).slice(0, 8) + String(1 + rnd(28)).padStart(2, '0'), rule = Object.keys(RIGHT)[i % 3];
    const plain = { id: 'L', name: 'L', startDate, principalCents: (20 + rnd(280)) * 10000, annualRatePct: (600 + rnd(1800)) / 100, termMonths: [9, 12, 15][rnd(3)], billingModel, ...TERMS };
    const plan = tp.evaluateServicingLoan({ ...plain, snapshotDate: startDate }), payment = plan.summary.regularPaymentCents, due = plan.bills.map(b => b.dueDate);
    const agreed = plus(due[1], 1 + rnd(20)), day = plus(agreed, rnd((Date.parse(due[2]) - Date.parse(agreed)) / 864e5 + 1));
    const loan = { ...plain, contractPaymentCents: payment, deposits: due.slice(0, 2).map(d => ({ id: d, effectiveDate: d, amountCents: payment })), changes: [{ ...agreement(rule), effectiveDate: agreed, firstDueDate: due[2] }] };
    const principal = seen(loan, due[1]).summary.remainingPrincipalCents, perDay = plain.annualRatePct / 100 / 360, before = principal * perDay * days360(due[1], agreed);
    const base = principal + (rule === 'ADD_TO_PRINCIPAL' ? before : 0), right = base + (rule === 'KEEP' ? before : 0) + base * perDay * days360(agreed, day);
    if (Math.abs(payoff(loan, day) - right) > 3) wrong.push(`${rule}, ${usd(plain.principalCents)} at ${plain.annualRatePct}% from ${startDate}, agreed ${agreed}: payoff on ${day} ${usd(payoff(loan, day))}, right is ${usd(Math.round(right))}`);
  }
  assert.equal(wrong.length, 0, `${wrong.length} of 200 wrong, for example:\n${wrong.slice(0, 3).join('\n')}`);
});
