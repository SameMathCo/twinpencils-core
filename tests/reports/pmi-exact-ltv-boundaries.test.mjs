import test from 'node:test'
import assert from 'node:assert/strict'
import * as tp from '@samemathco/twinpencils-core'
await tp.init()
for (const [pmiType,termMonths,threshold,period,expected] of [
  ['FHA_MIP',144,9000000,133,[406,813]],
  ['BORROWER_PAID_CONVENTIONAL',120,8000000,1,[8000,16000]]
]) for (const scale of [1,2]) test(pmiType+' scale '+scale,()=>{
  function get(extra) {
    return tp.evaluatePmiSchedule({
      startDate:'2026-01-01', originalPropertyValueCents:10000000*scale,
      originalLoanAmountCents:(threshold+extra*termMonths)*scale,
      annualRatePct:0, termMonths, pmiType, pmiAnnualRateBps:120,
      roundingMode:'ROUND_HALF_UP'
    }).periods[period-1]
  }
  assert.equal(get(-1).pmiActive,false)
  assert.equal(get(0).pmiActive,false)
  assert.equal(get(5).pmiActive,true)
  assert.equal(get(1).monthlyPmiCents,expected[scale-1])
})
