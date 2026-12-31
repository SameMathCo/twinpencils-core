import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();
function result(min, first, returned, amount, rate, second) {
  const cycle = {cycleStartDate:'2026-04-01', cycleEndDate:'2026-04-30', yearBasisDays:360,
    priorMinPaymentDueCents:min, buckets:[
      {id:'high',annualRatePct:rate,openingBalanceCents:amount}, {id:'low',annualRatePct:0,openingBalanceCents:0}],
    transactions:[
      {date:'2026-04-01', kind:'CREDIT', bucketId:'high', amountCents:returned},
      {date:'2026-04-02', kind:'PAYMENT', amountCents:first},
      {date:'2026-04-03', kind:'CHARGE', bucketId:'high', amountCents:amount},
      {date:'2026-04-03', kind:'CHARGE', bucketId:'low', amountCents:amount},
      {date:'2026-04-04', kind:'PAYMENT', amountCents:second},
    ]};
  const r = tp.evaluateRevolvingCycle(cycle);
  return [r.buckets[1].totalPaymentsCents,r.totalInterestCents,r.closingTotalCents,tp.certifyRevolvingAccount({cycle}).status];
}
test('first payment meets minimum and becomes credit', () => {
  assert.deepEqual(result(2500,2500,100000,100000,24,20000), [0,1460,178960,'CERTIFIED']);
});
test('first payment exceeds minimum and pays off ten dollars', () => {
  assert.deepEqual(result(3000,5000,49000,50000,12,10000), [0,340,86340,'CERTIFIED']);
});
test('controls: zero minimum and minimum fully applied to old debt', () => {
  assert.deepEqual(result(0,2500,100000,100000,24,20000), [0,1460,178960,'CERTIFIED']);
  assert.deepEqual(result(2500,2500,97500,100000,24,20000), [0,1508,181508,'CERTIFIED']);
});
