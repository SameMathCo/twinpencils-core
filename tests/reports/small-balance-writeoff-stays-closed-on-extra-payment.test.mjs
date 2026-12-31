import test from 'node:test'
import assert from 'node:assert/strict'
import * as tp from '@samemathco/twinpencils-core'
await tp.init()
const run=tp.evaluateServicingLoan
const pay=(effectiveDate,amountCents)=>({id:effectiveDate,effectiveDate,amountCents})
for(const billingModel of ['DAILY_SIMPLE_INTEREST','AMORTIZED','MONTHLY_ON_BALANCE'])
for(const [principalCents,annualRatePct,due,cap,gap,later] of [
  [120000,12,121200,500,500,1],[360000,24,367200,600,599,2]
]) test(billingModel+' '+principalCents,()=>{
  const p=pay('2026-02-01',due-gap), q=pay('2026-03-01',later)
  const x={id:'A',name:'A',billingModel,principalCents,annualRatePct,
    contractPaymentCents:due,smallBalanceCents:cap,termMonths:1,
    allocationStrategy:'FIFO',convention:'THIRTY_360',roundingMode:'ROUND_HALF_UP',
    startDate:'2026-01-01',snapshotDate:q.effectiveDate,deposits:[p]}
  const first=run({...x,snapshotDate:p.effectiveDate})
  assert.equal(first.summary.writtenOffSmallBalanceCents,gap)
  assert.equal(run(x).summary.payoffQuoteCents,0)
  const opening=first.closingSnapshot
  const state=r=>[r.summary.payoffQuoteCents,r.highlights.daysPastDue,r.summary.unallocatedOverpaymentCents]
  assert.deepEqual(state(run({...x,opening,contractPaymentCents:opening.regularPaymentCents,deposits:[q]})),[0,0,later])
  assert.deepEqual(state(run({...x,deposits:[p,q]})),[0,0,later])
})
