// AMORTIZED loans with a refund. Money that went back can't leave anything behind.
// Run:  node --test amortized-refunds.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = c => (c < 0 ? '-$' : '$') + (Math.abs(c) / 100).toFixed(2);
const LOAN = {
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1000000, annualRatePct: 12, termMonths: 12, billingModel: 'AMORTIZED',
  convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO', contractPaymentCents: 88849,
};
const pay = (day, more) => ({ id: `P${day}${more ? 'again' : ''}`, effectiveDate: day, amountCents: 88849, ...more });
const agreed = (type, more) => ({ changes: [{ id: 'C', type, effectiveDate: '2026-03-10', ...more }] });

// 1. March is paid twice on March 1. The change is agreed on March 10. The second payment goes back on March 20.
const seen = (change, day, twice) => {
  const deposits = [pay('2026-02-01'), pay('2026-03-01')];
  if (twice) deposits.push(pay('2026-03-01', { refunds: [{ id: 'R', effectiveDate: '2026-03-20', amountCents: 88849 }] }));
  if (day > '2026-04-01') deposits.push(pay('2026-04-01'));
  const loan = { ...LOAN, ...change, deposits, snapshotDate: day }, r = tp.evaluateServicingLoan(loan);
  return { payoff: usd(r.summary.payoffQuoteCents), pastDue: usd(r.summary.totalPastDueCents), daysLate: r.highlights.daysPastDue, certificate: tp.certifyServicingLoan(loan).status };
};

const KINDS = {
  'nothing agreed': {},
  'everything still owed is forgiven': agreed('FORGIVE', { forgiveRemaining: true }),
  '$500.00 of principal forgiven': agreed('FORGIVE', { principalCents: 50000 }),
  '$1,000.00 set aside': agreed('SET_ASIDE', { principalCents: 100000 }),
  'new agreement, $800.00 from April 1': agreed('MODIFY', { firstDueDate: '2026-04-01', paymentCents: 80000, payments: 12 }),
  'every two weeks from April 1': agreed('FREQUENCY', { paymentFrequency: 'BI_WEEKLY', firstDueDate: '2026-04-01' }),
  '4 more payments': agreed('TERM', { addPayments: 4, payment: 'RECALCULATE' }),
  'due date moved to April 10': agreed('DUE_DATE', { dueDate: '2026-04-01', newDueDate: '2026-04-10' }),
};
for (const [name, change] of Object.entries(KINDS)) test(`1. ${name}: same loan as without the second payment`, () => {
  for (const day of ['2026-03-31', '2026-04-20']) assert.deepEqual(seen(change, day, true), seen(change, day, false), `on ${day}`);
});

// 200 random loans. A payment that went back can't raise the interest, and it can't lower it either.
let state = 20261224;
const rnd = n => { state = (state + 0x6d2b79f5) >>> 0; let t = state; t = Math.imul(t ^ (t >>> 15), t | 1); t ^= t + Math.imul(t ^ (t >>> 7), t | 61); return ((t ^ (t >>> 14)) >>> 0) % n; };
const plus = (day, n) => new Date(Date.parse(day) + n * 864e5).toISOString().slice(0, 10);
test('1. 200 random loans: same loan as without the second payment', () => {
  const wrong = [];
  for (let i = 0; i < 200; i++) {
    const startDate = plus('2025-01-01', rnd(330)).slice(0, 8) + String(1 + rnd(28)).padStart(2, '0');
    const plain = { ...LOAN, startDate, principalCents: (20 + rnd(280)) * 10000, annualRatePct: (600 + rnd(1800)) / 100, termMonths: [9, 12, 15][rnd(3)], contractPaymentCents: undefined };
    const plan = tp.evaluateServicingLoan({ ...plain, snapshotDate: startDate }), payment = plan.summary.regularPaymentCents, due = plan.bills.map(b => b.dueDate);
    const agreedOn = plus(due[1], 1 + rnd(8)), back = plus(agreedOn, 1 + rnd(8)), day = plus(back, 1 + rnd(40));
    const kind = ['forgive', 'set aside', 'new agreement', 'every two weeks'][i % 4], cents = 10000 + rnd(50000);
    const change = { id: 'C', effectiveDate: agreedOn, ...{ 'forgive': { type: 'FORGIVE', principalCents: cents }, 'set aside': { type: 'SET_ASIDE', principalCents: cents },
      'new agreement': { type: 'MODIFY', firstDueDate: due[2], paymentCents: Math.round(payment * 0.8), payments: 14 }, 'every two weeks': { type: 'FREQUENCY', paymentFrequency: 'BI_WEEKLY', firstDueDate: due[2] } }[kind] };
    const one = d => ({ id: d, effectiveDate: d, amountCents: payment }), kept = [due[0], due[1]].map(one);
    const loan = { ...plain, contractPaymentCents: payment, changes: [change], snapshotDate: day };
    const a = tp.evaluateServicingLoan({ ...loan, deposits: [...kept, { ...one(due[1]), id: 'again', refunds: [{ id: 'R', effectiveDate: back, amountCents: payment }] }] }), b = tp.evaluateServicingLoan({ ...loan, deposits: kept });
    const off = a.summary.payoffQuoteCents - b.summary.payoffQuoteCents;
    if (Math.abs(off) > 2 || a.highlights.daysPastDue !== b.highlights.daysPastDue)
      wrong.push(`${usd(plain.principalCents)} at ${plain.annualRatePct}% from ${startDate}, ${kind} on ${agreedOn}, back ${back}, seen ${day}: payoff ${usd(a.summary.payoffQuoteCents)}, right is ${usd(b.summary.payoffQuoteCents)}`);
  }
  assert.equal(wrong.length, 0, `${wrong.length} of 200 wrong, for example:\n${wrong.slice(0, 4).join('\n')}`);
});

// 2. The certificate on a correct loan with a skipped month.
test('2. Skipped month, $500.00 paid, $400.00 back: the payoff is the one without a payment, less the $100.00 kept, and the certificate passes', () => {
  const { contractPaymentCents, ...plain } = LOAN, loan = { ...plain, skippedPeriods: [2], snapshotDate: '2026-03-20' };
  const paid = { ...loan, deposits: [{ id: 'P', effectiveDate: '2026-02-10', amountCents: 50000, refunds: [{ id: 'R', effectiveDate: '2026-02-20', amountCents: 40000 }] }] };
  const without = tp.evaluateServicingLoan({ ...loan, deposits: [] }).summary.payoffQuoteCents; // $10,250.46
  assert.equal(usd(tp.evaluateServicingLoan(paid).summary.payoffQuoteCents), usd(without - 10000));
  const c = tp.certifyServicingLoan(paid);
  assert.equal(c.status, 'CERTIFIED', c.invariants.filter(i => !i.passed).map(i => i.detail).join('; '));
});

// 3. Interest-only months: the bills can't show more money than the borrower left with the lender.
const onBills = loan => tp.evaluateServicingLoan(loan).bills.map(b => ({ total: b.totalPaidCents, parts: b.paidFeesCents + b.paidInterestCents + b.paidPrincipalCents }));
for (const billingModel of ['AMORTIZED', 'DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE']) {
  const { contractPaymentCents, ...plain } = LOAN, loan = { ...plain, billingModel, interestOnlyPeriods: 2, snapshotDate: '2026-02-05' };
  test(`3. ${billingModel}: two interest-only months, $500.00 paid on January 15 and all of it back on January 20, so nothing is paid`, () => {
    const bills = onBills({ ...loan, deposits: [{ id: 'P', effectiveDate: '2026-01-15', amountCents: 50000, refunds: [{ id: 'R', effectiveDate: '2026-01-20', amountCents: 50000 }] }] });
    assert.equal(usd(bills.reduce((s, b) => s + b.total, 0)), '$0.00');
  });
  test(`3. ${billingModel}: the same with a $25.00 fee on the first bill, $885.00 paid and $868.00 back: $17.00 is paid, and the parts of each bill add up`, () => {
    const bills = onBills({ ...loan, perTermFees: [{ period: 1, feeCents: 2500 }], deposits: [{ id: 'P', effectiveDate: '2026-01-06', amountCents: 88500, refunds: [{ id: 'R', effectiveDate: '2026-01-15', amountCents: 86800 }] }] });
    assert.equal(usd(bills.reduce((s, b) => s + b.total, 0)), '$17.00');
    for (const [i, b] of bills.entries()) assert.equal(usd(b.parts), usd(b.total), `bill ${i + 1}`);
  });
}
