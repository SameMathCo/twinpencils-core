// An interest credit, then a little extra money. Paying $1.00 can't raise what is owed.
// $10,000 at 12%, 12 months from 2026-01-01, 30/360, $888.49 on the 1st. February and March are paid on time, so $8,415.14 is left.
// On March 10 the lender gives $150.00 of interest back (`interestAdjustments`, -15000). On March 15 the borrower pays $1.00 extra.
// March costs $84.15 of interest, $2.81 a day.
// Run: node --test extra-money-after-an-interest-credit.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = c => (c < 0 ? '-$' : '$') + (Math.abs(c) / 100).toFixed(2);
const plus = (day, n) => new Date(Date.parse(day) + n * 864e5).toISOString().slice(0, 10);
const TERMS = { convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO' };
const LOAN = { id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1000000, annualRatePct: 12, termMonths: 12, contractPaymentCents: 88849, ...TERMS };
const PAID = ['2026-02-01', '2026-03-01'].map(d => ({ id: d, effectiveDate: d, amountCents: 88849 }));
const DOLLAR = on => ({ id: 'X', effectiveDate: on, amountCents: 100 });
const seen = (billingModel, credit, day, extra = [], more = {}) => {
  const loan = { ...LOAN, ...more, billingModel, interestAdjustments: [{ id: 'A', effectiveDate: '2026-03-10', amountCents: -credit }], deposits: [...PAID, ...extra].filter(p => p.effectiveDate <= day), snapshotDate: day };
  return { payoff: tp.evaluateServicingLoan(loan).summary.payoffQuoteCents, status: tp.certifyServicingLoan(loan).status };
};
const near = (got, right, what) => assert.ok(Math.abs(got - right) <= 2, `${what}: ${usd(got)}, right is ${usd(right)}`);

for (const model of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
  test(`${model}: $150.00 of interest back on March 10, $1.00 paid on March 15`, () => {
    near(seen(model, 15000, '2026-03-15').payoff, 830441, 'payoff on March 15 without the $1.00'); //    8,415.14 + 39.27 (14 days) - 150.00
    near(seen(model, 15000, '2026-03-15', [DOLLAR('2026-03-15')]).payoff, 830341, 'payoff on March 15'); // $1.00 less
    near(seen(model, 15000, '2026-03-31', [DOLLAR('2026-03-15')]).payoff, 834549, 'payoff on March 31'); // 8,415.14 + 81.35 (29 days) - 150.00 - 1.00
  });
  test(`${model}: $50.00 of interest back, and the certificate passes`, () => {
    const r = seen(model, 5000, '2026-03-31', [DOLLAR('2026-03-15')]);
    near(r.payoff, 844549, 'payoff on March 31');
    assert.equal(r.status, 'CERTIFIED');
  });
  test(`${model}: the $1.00 comes before the interest goes back, and the certificate passes`, () => {
    const r = seen(model, 15000, '2026-03-15', [DOLLAR('2026-03-05')]);
    near(r.payoff, 830341, 'payoff on March 15');
    assert.equal(r.status, 'CERTIFIED');
  });
  test(`${model}: the same with interestAdjustmentCreditToPrincipal, the $1.00 lowers the payoff by $1.00`, () => {
    const toPrincipal = { interestAdjustmentCreditToPrincipal: true };
    const without = seen(model, 15000, '2026-03-15', [], toPrincipal), withIt = seen(model, 15000, '2026-03-15', [DOLLAR('2026-03-15')], toPrincipal);
    near(withIt.payoff, without.payoff - 100, 'payoff on March 15');
    assert.equal(withIt.status, 'CERTIFIED');
  });
}

// Random loans: interest goes back, then $1.00 comes in before the next due date. The payoff must go down by $1.00 or a little more.
let state = 20261224;
const rnd = n => { state = (Math.imul(state, 1103515245) + 12345) >>> 0; return (state >>> 8) % n; };
for (const billingModel of ['DAILY_SIMPLE_INTEREST', 'AMORTIZED']) test(`${billingModel}: 200 random loans, $1.00 never raises the payoff`, () => {
  const wrong = [];
  for (let i = 0; i < 200; i++) {
    const startDate = plus('2025-01-01', rnd(330)).slice(0, 8) + String(1 + rnd(28)).padStart(2, '0');
    const plain = { id: 'L', name: 'L', startDate, principalCents: (20 + rnd(280)) * 10000, annualRatePct: (600 + rnd(1800)) / 100, termMonths: [9, 12, 15][rnd(3)], billingModel, ...TERMS };
    const plan = tp.evaluateServicingLoan({ ...plain, snapshotDate: startDate }), payment = plan.summary.regularPaymentCents, due = plan.bills.map(b => b.dueDate);
    const back = plus(due[1], 1 + rnd(10)), paid = plus(back, rnd(8)), day = plus(paid, rnd(8)), credit = 2000 + rnd(28000);
    const loan = { ...plain, contractPaymentCents: payment, snapshotDate: day, interestAdjustments: [{ id: 'A', effectiveDate: back, amountCents: -credit }], deposits: due.slice(0, 2).map(d => ({ id: d, effectiveDate: d, amountCents: payment })) };
    const without = tp.evaluateServicingLoan(loan).summary.payoffQuoteCents, withIt = tp.evaluateServicingLoan({ ...loan, deposits: [...loan.deposits, DOLLAR(paid)] }).summary.payoffQuoteCents;
    if (Math.abs(without - withIt - 100) > 3) wrong.push(`${usd(plain.principalCents)} at ${plain.annualRatePct}% from ${startDate}, ${usd(credit)} back ${back}, $1.00 paid ${paid}: payoff on ${day} ${usd(without)} without it, ${usd(withIt)} with it`);
  }
  assert.equal(wrong.length, 0, `${wrong.length} of 200 wrong, for example:\n${wrong.slice(0, 3).join('\n')}`);
});
