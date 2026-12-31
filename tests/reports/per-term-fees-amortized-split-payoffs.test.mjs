// Issue #346: A future perTermFees entry changes AMORTIZED split payoffs and can turn excess cash into interest
import test from 'node:test';
import * as t from '@samemathco/twinpencils-core'
await t.init();
test('#346: A future perTermFees entry changes AMORTIZED split payoffs and can turn excess cash into interest', () => {
  const origExit = process.exitCode;
  process.exitCode = 0;
  try {
    for(const [principalCents,annualRatePct] of [[1000000,12],[600000,18]])
    for(const type of ['NONE','FREQUENCY','MODIFY'])for(const fee of [0,500]){
      const d='2026-01-20', earned=Math.round(principalCents*annualRatePct*19/36000)
      const total=principalCents+earned, first=Math.floor(total/2)
      const changes=type==='NONE'?[]:[{type,id:'X',effectiveDate:d,firstDueDate:'2026-02-01',
        ...(type==='FREQUENCY'?{paymentFrequency:'BI_WEEKLY'}:{payments:12,paymentCents:80000})}]
      const loan={id:'L',name:'L',principalCents,annualRatePct,termMonths:12,
        billingModel:'AMORTIZED',convention:'THIRTY_360',roundingMode:'ROUND_HALF_UP',
        startDate:'2026-01-01',snapshotDate:d,allocationStrategy:'FIFO',changes,
        perTermFees:fee?[{period:2,feeCents:fee,financeCharge:true}]:[]}
      const run=(...amounts)=>{
        const deposits=amounts.map((amountCents,i)=>({id:'p'+i,effectiveDate:d,amountCents}))
        const input={...loan,deposits}, s=t.evaluateServicingLoan(input).summary
        return [s.payoffQuoteCents,s.totalPaidInterestCents,s.unallocatedOverpaymentCents,t.certifyServicingLoan(input).status]
      }
      const quoted=run()[0], afterFirst=run(first)
      console.log(principalCents,type,fee,quoted,afterFirst)
      if(quoted!==total||afterFirst[0]!==total-first)process.exitCode=1
      for(const more of [0,1,499]){
        const lump=run(total+more), split=run(first,total-first+more)
        console.log({more,lump,split})
        if(String(lump)!==String([0,earned,more,'CERTIFIED']) || String(lump)!==String(split))process.exitCode=1
      }
    }
    if (process.exitCode) throw new Error('Reporter check failed with exitCode ' + process.exitCode);
  } finally {
    process.exitCode = origExit;
  }
});
