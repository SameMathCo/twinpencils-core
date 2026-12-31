import test from 'node:test'
import assert from 'node:assert/strict'
import * as tp from '@samemathco/twinpencils-core'
await tp.init()
const run=tp.evaluateServicingLoan, date='2026-02-01'
const pay=(effectiveDate,amountCents)=>({id:effectiveDate,effectiveDate,amountCents})
for(const [principalCents,annualRatePct,due,next] of [[100000,11,33333,34527],[200000,12,66666,69141]]){
  const x={id:'L',name:'L',principalCents,annualRatePct,termMonths:3,
    startDate:'2026-01-01',snapshotDate:date,contractPaymentCents:due,
    convention:'ACTUAL_365',billingModel:'DAILY_SIMPLE_INTEREST',
    allocationStrategy:'FIFO',roundingMode:'ROUND_HALF_UP',
    changes:[{id:'r',type:'RATE',effectiveDate:date,annualRatePct:18,payment:'RECALCULATE'}]}
  for(const a of [0,1,Math.round(due/2),due]) test(principalCents+' payment '+a,()=>{
    const y={...x,deposits:a?[pay(date,a)]:[]}
    assert.deepEqual(run(y).bills.map(b=>b.totalDueCents),[due,next,next])
  })
  test(principalCents+' pays as quoted',()=>{
    const deposits=run(x).bills.slice(0,2).map(b=>pay(b.dueDate,b.totalDueCents))
    const r=run({...x,snapshotDate:'2026-03-02',deposits})
    assert.deepEqual([r.summary.totalPastDueCents,r.highlights.daysPastDue],[0,0])
  })
}
