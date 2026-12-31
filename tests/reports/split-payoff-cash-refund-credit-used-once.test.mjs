import test from 'node:test'
import assert from 'node:assert/strict'
import * as tp from '@samemathco/twinpencils-core'
await tp.init()
for (const [principalCents,annualRatePct,refund] of [[1000000,12,200000],[600000,18,100000]])
for (const creditUnusedDaysOnPayoff of ['SAME_DAY',true])
test('Reopened quote after split payoff '+principalCents+' '+creditUnusedDaysOnPayoff,()=>{
  const loan = {id:'M',name:'M',startDate:'2026-01-01',snapshotDate:'2026-01-25',
    principalCents,annualRatePct,termMonths:12,billingModel:'MONTHLY_ON_BALANCE',
    convention:'THIRTY_360',allocationStrategy:'FIFO',roundingMode:'ROUND_HALF_UP',
    partialMonths:{extraPrincipal:'BY_DAYS'},creditUnusedDaysOnPayoff}
  const interest = Math.round(principalCents*annualRatePct*19/36000)
  const total = principalCents+interest, half = Math.floor(total/2)
  function run(...amounts) {
    const deposits = amounts.map((amountCents,i)=>({id:'P'+i,effectiveDate:'2026-01-20',amountCents}))
    deposits.at(-1).refunds=[{id:'R',effectiveDate:'2026-01-25',amountCents:refund}]
    return tp.evaluateServicingLoan({...loan,deposits}).summary
  }
  for (const s of [run(total),run(half,total-half)]) {
    assert.equal(s.totalPaidInterestCents,interest)
    assert.equal(s.remainingPrincipalCents,refund)
    assert.equal(s.accruedInterestToSnapshotCents,0)
    assert.equal(s.payoffQuoteCents,refund)
  }
})
