// Issue #356: The last open bill omits the pro rata rebate after extra principal shortens the schedule
import test from 'node:test';
import * as tp from '@samemathco/twinpencils-core'
import assert from 'node:assert/strict'
await tp.init();
test('#356: The last open bill omits the pro rata rebate after extra principal shortens the schedule', () => {
  const origExit = process.exitCode;
  process.exitCode = 0;
  try {
    for(const billingModel of ['AMORTIZED','DAILY_SIMPLE_INTEREST','MONTHLY_ON_BALANCE'])
    for(const extra of [0,20000])for(const originationFeeCents of [0,3650,10000]){
      const x={id:'L',name:'L',billingModel,principalCents:120000,annualRatePct:0,
        termMonths:12,startDate:'2026-01-01',snapshotDate:'2026-01-20',convention:'THIRTY_360',
        allocationStrategy:'FIFO',roundingMode:'ROUND_HALF_UP',originationFeeCents,
        originationFeeRebateMethod:'PRO_RATA_TIME',deposits:extra?[{id:'X',effectiveDate:'2026-01-20',
          amountCents:extra,applyTo:['PRINCIPAL']}]:[]}
      const bills=tp.evaluateServicingLoan(x).bills.filter(b=>b.remainingDueCents>0)
      const payments=bills.map(b=>({id:b.dueDate,effectiveDate:b.dueDate,amountCents:b.remainingDueCents}))
      const last=payments.pop(), rebate=extra?Math.round(originationFeeCents*61/365):0
      assert.equal(last.effectiveDate,extra?'2026-11-01':'2027-01-01')
      const due=120000-extra-payments.reduce((a,b)=>a+b.amountCents,0)-rebate
      const run=(...more)=>tp.evaluateServicingLoan({...x,snapshotDate:last.effectiveDate,
        deposits:[...x.deposits,...payments,...more]}).summary
      assert.equal(run().payoffQuoteCents,due)
      const exact=run({...last,amountCents:due}), paid=run(last)
      assert.deepEqual([exact.payoffQuoteCents,exact.unallocatedOverpaymentCents],[0,0])
      const c=tp.certifyServicingLoan(x)
      console.log(billingModel,extra,originationFeeCents,last.amountCents,due,paid.unallocatedOverpaymentCents,c.status)
      if(paid.payoffQuoteCents||paid.unallocatedOverpaymentCents||c.status!=='CERTIFIED')process.exitCode=1
    }
    if (process.exitCode) throw new Error('Reporter check failed with exitCode ' + process.exitCode);
  } finally {
    process.exitCode = origExit;
  }
});
