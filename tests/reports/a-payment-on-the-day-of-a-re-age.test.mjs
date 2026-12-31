// A payment on the day of a RE_AGE, daily and monthly interest. ADR 0011: the RE_AGE is phase 3 of the day, payments are phase 6.
// So the bills are rebuilt first, and the payment then goes to the bills of the new plan.
//
// $10,000.00 at 12% for 12 months from 2026-01-01, THIRTY_360, FIFO, ROUND_HALF_UP. Nothing is paid until April 10. That day the
// loan is re-aged (the three missed bills move to the end) and $1,000.00 are paid. On April 26 the loan is handed over.
//
// All loans made up.  Run:  node --test a-payment-on-the-day-of-a-re-age.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';

await tp.init();

const usd = (cents) => (cents / 100).toFixed(2);
const MODELS = ['MONTHLY_ON_BALANCE', 'DAILY_SIMPLE_INTEREST'];
const LOAN = (billingModel, payDay, amountCents) => ({
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel,
  convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', changes: [{ id: 'A', type: 'RE_AGE', effectiveDate: '2026-04-10' }],
  deposits: [{ id: 'P', effectiveDate: payDay, amountCents }],
});
const see = (loan, snapshotDate) => tp.evaluateServicingLoan({ ...loan, snapshotDate });
const handedOver = (loan, day, snapshotDate) => see({
  ...loan, opening: see(loan, day).closingSnapshot, deposits: loan.deposits.filter((d) => d.effectiveDate > day), changes: loan.changes.filter((c) => c.effectiveDate > day),
}, snapshotDate);
const end = (r) => `$${usd(r.summary.projectedFinalPaymentCents)} on ${r.summary.projectedPayoffDate}`;

test('$1,000.00 paid that day: the last payment is $1,213.10 on April 1, 2027, after a hand-over too', () => {
  const loan = LOAN('MONTHLY_ON_BALANCE', '2026-04-10', 100_000);
  assert.equal(end(see(loan, '2026-05-28')), '$1213.10 on 2027-04-01');
  assert.equal(end(handedOver(loan, '2026-04-26', '2026-05-28')), '$1213.10 on 2027-04-01');
});

test('any amount, both models, handed over that day or later: the loan ends as in one run', () => {
  for (const model of MODELS) {
    for (const amount of [30_000, 50_000, 100_000, 200_000]) {
      const loan = LOAN(model, '2026-04-10', amount);
      for (const day of ['2026-04-10', '2026-04-26', '2026-05-20']) assert.equal(end(handedOver(loan, day, '2026-05-28')), end(see(loan, '2026-05-28')), `${model}, $${usd(amount)}, handed over ${day}`);
    }
  }
});

test('the bills are the same whether the payment comes that day or the day after', () => {
  // the next bill carries the $400.00 of interest of January to April: 4 x 10,000.00 x 1%
  for (const model of MODELS) {
    const [same, after] = ['2026-04-10', '2026-04-11'].map((day) => see(LOAN(model, day, 100_000), '2026-04-26').bills
      .filter((b) => b.totalDueCents > 0).slice(0, 4).map((b) => `${b.dueDate} interest ${usd(b.scheduledInterestCents)}`));
    assert.equal(same[0], '2026-05-01 interest 400.00', model);
    assert.deepEqual(same, after, model);
  }
});

test('the snapshot says what the plan stands on: $10,000.00, not $7,610.80', () => {
  assert.equal(usd(see(LOAN('MONTHLY_ON_BALANCE', '2026-04-10', 100_000), '2026-04-26').closingSnapshot.scheduledPrincipalCents), '10000.00');
});

test('control: the payoff is the same with and without the hand-over', () => {
  for (const model of MODELS) {
    const loan = LOAN(model, '2026-04-10', 100_000);
    assert.equal(handedOver(loan, '2026-04-26', '2026-05-28').summary.payoffQuoteCents, see(loan, '2026-05-28').summary.payoffQuoteCents, model);
  }
});

test('control: paid one day later, and AMORTIZED', () => {
  for (const [model, day] of [['MONTHLY_ON_BALANCE', '2026-04-11'], ['DAILY_SIMPLE_INTEREST', '2026-04-11'], ['AMORTIZED', '2026-04-10']]) {
    const loan = LOAN(model, day, 100_000);
    assert.equal(end(handedOver(loan, '2026-04-26', '2026-05-28')), end(see(loan, '2026-05-28')), model);
  }
});
