// A change is agreed on March 10. On March 20 a payment from March 1 goes back. The change must not get lost.
// $10,000 at 12%, 12 months from 2026-01-01, 30/360, $888.49 on the 1st. February and March are paid on time, so $8,415.14 is left.
// On March 1 the borrower pays the March bill twice by mistake. The second $888.49 goes back on March 20. So $7,526.65 earns interest
// from March 1 to 20, and $8,415.14 from March 20 on. Without a change that is $8,490.86 on March 31.
// Run: node --test change-before-a-refund.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = c => (c < 0 ? '-$' : '$') + (Math.abs(c) / 100).toFixed(2);
const plus = (day, n) => new Date(Date.parse(day) + n * 864e5).toISOString().slice(0, 10);
const TERMS = { convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO' };
const LOAN = {
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1000000, annualRatePct: 12, termMonths: 12, contractPaymentCents: 88849, ...TERMS,
  deposits: [
    { id: 'P1', effectiveDate: '2026-02-01', amountCents: 88849 },
    { id: 'P2', effectiveDate: '2026-03-01', amountCents: 88849 },
    { id: 'P3', effectiveDate: '2026-03-01', amountCents: 88849, refunds: [{ id: 'R', effectiveDate: '2026-03-20', amountCents: 88849 }] },
  ],
};
const seen = (billingModel, change, day = '2026-03-31') => {
  const loan = { ...LOAN, billingModel, snapshotDate: day, ...(change && { changes: [{ id: 'C', effectiveDate: '2026-03-10', ...change }] }) };
  return { ...tp.evaluateServicingLoan(loan), status: tp.certifyServicingLoan(loan).status };
};
const near = (got, right, what) => assert.ok(Math.abs(got - right) <= 2, `${what}: ${usd(got)}, right is ${usd(right)}`);

test('DAILY: $500.00 of principal is forgiven', () => {
  const r = seen('DAILY_SIMPLE_INTEREST', { type: 'FORGIVE', principalCents: 50000 });
  near(r.summary.remainingPrincipalCents, 791514, 'principal'); // 8,415.14 - 500.00
  near(r.summary.payoffQuoteCents, 798752, 'payoff'); //           + 22.58 (9 days on 7,526.65) + 23.42 (10 days on 7,026.65) + 26.38 (10 days on 7,915.14)
  assert.equal(r.status, 'CERTIFIED');
});

test('DAILY: $10.00 of interest is forgiven', () => {
  const r = seen('DAILY_SIMPLE_INTEREST', { type: 'FORGIVE', interestCents: 1000 });
  near(r.summary.payoffQuoteCents, 848086, 'payoff'); // 8,490.86 - 10.00
  assert.equal(r.status, 'CERTIFIED');
});

for (const model of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) test(`${model}: everything is forgiven, so nothing is owed`, () => {
  const r = seen(model, { type: 'FORGIVE', forgiveRemaining: true });
  assert.equal(r.summary.payoffQuoteCents, 0, `payoff ${usd(r.summary.payoffQuoteCents)}`);
  assert.equal(r.status, 'CERTIFIED');
});

test('DAILY: unpaid interest is added to principal', () => {
  const r = seen('DAILY_SIMPLE_INTEREST', { type: 'ADD_TO_PRINCIPAL', interestCents: 'ALL' });
  near(r.summary.remainingPrincipalCents, 843772, 'principal'); // 8,415.14 + 22.58
  assert.equal(r.status, 'CERTIFIED');
});

for (const model of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE']) test(`${model}: $1,000.00 is set aside and earns no interest`, () => {
  const r = seen(model, { type: 'SET_ASIDE', principalCents: 100000 });
  near(r.summary.remainingPrincipalCents, 741514, 'principal that earns interest'); // 8,415.14 - 1,000.00
  near(r.summary.payoffQuoteCents, 848420, 'payoff'); // 8,415.14 + 22.58 + 21.76 (10 days on 6,526.65) + 24.72 (10 days on 7,415.14)
  assert.equal(r.status, 'CERTIFIED');
});

test('DAILY: a new payment of $600.00 from April 1 on', () => {
  const r = seen('DAILY_SIMPLE_INTEREST', { type: 'MODIFY', firstDueDate: '2026-04-01', paymentCents: 60000, payments: 15 });
  assert.equal(r.bills.find(b => b.dueDate === '2026-04-01').totalDueCents, 60000, 'the April bill asks for the new payment');
});

test('keep: without a change, and with the same $500.00 as a balanceModifications entry', () => {
  near(seen('DAILY_SIMPLE_INTEREST').summary.payoffQuoteCents, 849086, 'payoff without a change');
  const loan = { ...LOAN, billingModel: 'DAILY_SIMPLE_INTEREST', snapshotDate: '2026-03-31', balanceModifications: [{ id: 'B', effectiveDate: '2026-03-10', amountCents: -50000 }] };
  near(tp.evaluateServicingLoan(loan).summary.payoffQuoteCents, 798752, 'payoff with a balanceModifications entry');
  assert.equal(tp.certifyServicingLoan(loan).status, 'CERTIFIED');
});

// Random loans: a bill is paid twice, something is agreed, the second payment goes back.
let state = 20261224;
const rnd = n => { state = (Math.imul(state, 1103515245) + 12345) >>> 0; return (state >>> 8) % n; };
const random = billingModel => {
  const startDate = plus('2025-01-01', rnd(330)).slice(0, 8) + String(1 + rnd(28)).padStart(2, '0');
  const plain = { id: 'L', name: 'L', startDate, principalCents: (20 + rnd(280)) * 10000, annualRatePct: (600 + rnd(1800)) / 100, termMonths: [9, 12, 15][rnd(3)], billingModel, ...TERMS };
  const plan = tp.evaluateServicingLoan({ ...plain, snapshotDate: startDate }), payment = plan.summary.regularPaymentCents, due = plan.bills.map(b => b.dueDate);
  const agreed = plus(due[1], 1 + rnd(8)), back = plus(agreed, 1 + rnd(8)), day = plus(back, 1 + rnd(8));
  const deposits = [...due.slice(0, 2).map(d => ({ id: d, effectiveDate: d, amountCents: payment })), { id: 'TWICE', effectiveDate: due[1], amountCents: payment, refunds: [{ id: 'R', effectiveDate: back, amountCents: payment }] }];
  return { loan: { ...plain, contractPaymentCents: payment, snapshotDate: day, deposits }, payment, due, agreed, back, day };
};
const story = (loan, due, agreed, back) => `${usd(loan.principalCents)} at ${loan.annualRatePct}% from ${loan.startDate}, paid twice ${due[1]}, agreed ${agreed}, back ${back}`;

test('DAILY: 200 random loans, FORGIVE and a balanceModifications entry give the same loan', () => {
  const wrong = [];
  for (let i = 0; i < 200; i++) {
    const { loan, due, agreed, back, day } = random('DAILY_SIMPLE_INTEREST'), cents = 1000 + rnd(90000);
    const a = { ...loan, changes: [{ type: 'FORGIVE', id: 'C', effectiveDate: agreed, principalCents: cents }] };
    const b = { ...loan, balanceModifications: [{ id: 'B', effectiveDate: agreed, amountCents: -cents }] };
    const x = tp.evaluateServicingLoan(a).summary, y = tp.evaluateServicingLoan(b).summary;
    if (Math.abs(x.payoffQuoteCents - y.payoffQuoteCents) > 2 || x.remainingPrincipalCents !== y.remainingPrincipalCents)
      wrong.push(`${story(loan, due, agreed, back)}, ${usd(cents)} forgiven: payoff on ${day} ${usd(x.payoffQuoteCents)}, right is ${usd(y.payoffQuoteCents)}`);
  }
  assert.equal(wrong.length, 0, `${wrong.length} of 200 wrong, for example:\n${wrong.slice(0, 3).join('\n')}`);
});

// The same against interest counted here in plain JavaScript, day by day.
const days360 = (a, b) => { const [y, m, d] = a.split('-').map(Number), [Y, M, D] = b.split('-').map(Number); return (Y - y) * 360 + (M - m) * 30 + Math.min(D, 30) - Math.min(d, 30); };
const KINDS = {
  'forgive principal': c => ({ type: 'FORGIVE', principalCents: c }), 'forgive interest': c => ({ type: 'FORGIVE', interestCents: c }),
  'add interest to principal': () => ({ type: 'ADD_TO_PRINCIPAL', interestCents: 'ALL' }), 'set aside': c => ({ type: 'SET_ASIDE', principalCents: c }),
};
const CHECKED = { DAILY_SIMPLE_INTEREST: Object.keys(KINDS), MONTHLY_ON_BALANCE: ['set aside'] };
for (const [billingModel, kinds] of Object.entries(CHECKED)) test(`${billingModel}: 200 random loans, ${kinds.join(', ')}, against a plain day count`, () => {
  const wrong = [];
  for (let i = 0; i < 200; i++) {
    const { loan, payment, due, agreed, back, day } = random(billingModel), kind = kinds[i % kinds.length];
    const principal = tp.evaluateServicingLoan({ ...loan, deposits: loan.deposits.slice(0, 2), snapshotDate: due[1] }).summary.remainingPrincipalCents;
    const cost = (balance, from, to) => balance * loan.annualRatePct / 100 / 360 * days360(from, to);
    const first = cost(principal - payment, due[1], agreed), cents = kind === 'forgive interest' ? 1 + rnd(Math.floor(first)) : 1000 + rnd(50000);
    const off = { 'forgive principal': cents, 'set aside': cents, 'add interest to principal': -Math.round(first) }[kind] ?? 0;
    const later = cost(principal - payment - off, agreed, back) + cost(principal - off, back, day);
    const right = Math.round(principal + first + later - (kind.startsWith('forgive') ? cents : 0)), x = { ...loan, changes: [{ id: 'C', effectiveDate: agreed, ...KINDS[kind](cents) }] };
    const got = tp.evaluateServicingLoan(x).summary.payoffQuoteCents, status = tp.certifyServicingLoan(x).status;
    if (Math.abs(got - right) > 3 || status !== 'CERTIFIED') wrong.push(`${story(loan, due, agreed, back)}, ${kind} ${usd(cents)}: payoff on ${day} ${usd(got)}, right is ${usd(right)}, ${status}`);
  }
  assert.equal(wrong.length, 0, `${wrong.length} of 200 wrong, for example:\n${wrong.slice(0, 3).join('\n')}`);
});
