// Issue #353: MONTHLY_ON_BALANCE rejects a fully reconciled payoff with a pro rata origination fee rebate
import test from 'node:test';
import * as tp from '@samemathco/twinpencils-core'
import assert from 'node:assert/strict'
await tp.init();
test('#353: MONTHLY_ON_BALANCE rejects a fully reconciled payoff with a pro rata origination fee rebate', () => {
  const origExit = process.exitCode;
  process.exitCode = 0;
  try {
    // Two ordinary loans. The $100 origination fee is rebated in proportion
    // to the ACTUAL time left, while 30/360 governs interest. Positive inputs.
    const date='2026-01-20'
    let checked=0,unexpected=0
    for(const [principalCents,annualRatePct] of [[1000000,12],[600000,18]])
    for(const billingModel of ['DAILY_SIMPLE_INTEREST','AMORTIZED','MONTHLY_ON_BALANCE'])
    for(const originationFeeRebateMethod of ['NONE','PRO_RATA_TIME']){
      const loan={id:'L',name:'L',startDate:'2026-01-01',snapshotDate:date,principalCents,annualRatePct,termMonths:12,billingModel,convention:'THIRTY_360',allocationStrategy:'FIFO',roundingMode:'ROUND_HALF_UP',originationFeeCents:10000,originationFeeRebateMethod,deposits:[]}
      const interest=Math.round(principalCents*annualRatePct*19/36000)
      const rebate=originationFeeRebateMethod==='NONE'?0:Math.round(10000*346/365)
      const quote=principalCents+interest-rebate
      const before=tp.evaluateServicingLoan(loan).summary
      assert.equal(tp.certifyServicingLoan(loan).status,'CERTIFIED')
      assert.equal(before.payoffQuoteCents,quote)
      const paid={...loan,deposits:[{id:'Z',effectiveDate:date,amountCents:quote}]}
      const {summary:s,highlights:h}=tp.evaluateServicingLoan(paid)
      assert.deepEqual([s.totalPaidPrincipalCents,s.totalPaidInterestCents,s.originationFeeRebateCents,s.payoffQuoteCents,s.unallocatedOverpaymentCents,h.isPaidInFull],[principalCents-rebate,interest,rebate,0,0,true])
      const c=tp.certifyServicingLoan(paid)
      console.log(principalCents,billingModel,originationFeeRebateMethod,quote,c.status,c.invariants.filter(i=>!i.passed).map(i=>[i.id,i.detail]))
      checked++
      if(c.status!=='CERTIFIED')unexpected++
    }
    console.log({checked,unexpected})
    if(unexpected)process.exitCode=1
    if (process.exitCode) throw new Error('Reporter check failed with exitCode ' + process.exitCode);
  } finally {
    process.exitCode = origExit;
  }
});
