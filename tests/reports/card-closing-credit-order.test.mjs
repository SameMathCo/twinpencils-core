// Issue #354: Reordering APR buckets changes next statement interest when a credit covers part of accrued interest
// Run with node --test card-closing-credit-order.test.mjs
// QA law 11. One payment only. APRs are distinct. Changing the order of
// otherwise identical buckets must leave the next statement unchanged.
// docs/integration/20-cards-and-credit-lines.md describes the handover.
import test from 'node:test';
import assert from 'node:assert/strict';
import { init, evaluateRevolvingCycle, certifyRevolvingAccount } from '@samemathco/twinpencils-core';
await init();
const bucket = (id, annualRateBps, openingBalanceCents) =>
  ({ id, kind: 'CASH_ADVANCE', annualRateBps, openingBalanceCents });
const previous = [bucket('low', 1200, 100000), bucket('high', 2400, 100000)];
const daily = [bucket('low', 1800, 80000), bucket('high', 3600, 60000)];

function certified(cycle) {
  const result = evaluateRevolvingCycle(cycle);
  assert.equal(certifyRevolvingAccount({cycle}).status, 'CERTIFIED');
  return result;
}

function compare(method, original, on, payment, expectedInterest, expectedOwed) {
  function run(buckets) {
    const terms = { yearBasisDays: 360, balanceMethod: method };
    const r = certified({
      ...terms, cycleStartDate: '2028-09-01', cycleEndDate: '2028-09-30', buckets,
      transactions: [{ date: on, kind: 'PAYMENT', amountCents: payment }],
    });
    assert.equal(r.totalInterestCents, expectedInterest);
    assert.equal(r.closingTotalCents, expectedOwed);
    // Hold bucket order fixed in the second statement. Only the dollar
    // amounts passed through from the first statement can now differ.
    const next = original.map(b =>
      bucket(b.id, b.annualRateBps, r.buckets.find(x => x.id === b.id).closingBalanceCents));
    const q = certified({
      ...terms, cycleStartDate: '2028-10-01', cycleEndDate: '2028-10-30', buckets: next,
      priorStatementBalanceCents: r.closingTotalCents,
      priorMinPaymentDueCents: r.newMinimumPaymentDueCents,
      openingCreditBalanceCents: r.creditBalanceCents,
    });
    return { lowClosing: next[0].openingBalanceCents, highClosing: next[1].openingBalanceCents,
      nextInterest: q.totalInterestCents, nextClosing: q.closingTotalCents };
  }
  assert.deepEqual(run(original), run([...original].reverse()));
}

test('Previous balance, $10 left to pay $30 of interest', () => {
  // 100000 * 12% / 12 = 1000, 100000 * 24% / 12 = 2000.
  compare('PREVIOUS_BALANCE', previous, '2028-09-01', 201000, 3000, 2000);
});
test('Average daily balance, $4 left to pay $20 of interest', () => {
  // 80000 * 18% * 20/360 = 800, 60000 * 36% * 20/360 = 1200.
  compare('AVERAGE_DAILY_BALANCE', daily, '2028-09-21', 140400, 2000, 1600);
});
test('Daily balance, $8 left to pay $20 of interest', () => {
  // 40 + 60 cents each day for 20 days.
  compare('DAILY_BALANCE', daily, '2028-09-21', 140800, 2000, 1200);
});
test('Control without overpayment', () =>
  compare('PREVIOUS_BALANCE', previous, '2028-09-01', 200000, 3000, 3000));
test('Control with credit covering all interest', () =>
  compare('PREVIOUS_BALANCE', previous, '2028-09-01', 203000, 3000, 0));
test('Control with adjusted balance and no interest due', () =>
  compare('ADJUSTED_BALANCE', previous, '2028-09-01', 201000, 0, 0));
