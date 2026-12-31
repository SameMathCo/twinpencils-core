import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();
const credit = (bucketId, amountCents) => ({date:'2026-04-01', kind:'CREDIT', bucketId, amountCents});
function result(low, high, rate, transactions, balanceMethod='ADJUSTED_BALANCE') {
  const cycle = {cycleStartDate:'2026-04-01', cycleEndDate:'2026-04-30', yearBasisDays:360, balanceMethod,
    buckets:[{id:'low', annualRatePct:0, openingBalanceCents:low},
             {id:'high', annualRatePct:rate, openingBalanceCents:high}], transactions};
  const r = tp.evaluateRevolvingCycle(cycle);
  return [r.totalInterestCents, r.closingTotalCents, r.creditBalanceCents, tp.certifyRevolvingAccount({cycle}).status];
}
test('credit pays both opening balances on the first day', () => {
  assert.deepEqual(result(10000, 90000, 24, [credit('low',100000)]), [0,0,0,'CERTIFIED']);
});
test('partial credit leaves 40000 cents at 12% for 30/360', () => {
  assert.deepEqual(result(20000, 50000, 12, [credit('low',30000)]), [400,40400,0,'CERTIFIED']);
});
test('controls: split credit, non-spilling credit, daily average', () => {
  assert.deepEqual(result(10000, 90000, 24, [credit('low',10000),credit('high',90000)]), [0,0,0,'CERTIFIED']);
  assert.deepEqual(result(10000, 90000, 24, [credit('low',10000)]), [1800,91800,0,'CERTIFIED']);
  assert.deepEqual(result(10000, 90000, 24, [credit('low',100000)],'AVERAGE_DAILY_BALANCE'), [0,0,0,'CERTIFIED']);
});
