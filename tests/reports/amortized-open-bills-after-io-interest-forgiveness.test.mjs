// Issue #357: AMORTIZED overstates the total of open bills after interest forgiveness during the first of two interest-only periods
import test from 'node:test';
import * as t from '@samemathco/twinpencils-core'
import assert from 'node:assert/strict'
await t.init();
test('#357: AMORTIZED overstates the total of open bills after interest forgiveness during the first of two interest-only periods', () => {
  const origExit = process.exitCode;
  process.exitCode = 0;
  try {
    for(const [principalCents,annualRatePct] of [[1000000,12],[600000,18]])
    for(const billingModel of ['AMORTIZED','DAILY_SIMPLE_INTEREST','MONTHLY_ON_BALANCE'])
    for(const interestCents of [0,1000]){
      const x={id:'L',name:'L',startDate:'2026-01-01',snapshotDate:'2026-01-20',
        principalCents,annualRatePct,termMonths:3,billingModel,interestOnlyPeriods:2,
        convention:'THIRTY_360',allocationStrategy:'FIFO',roundingMode:'ROUND_HALF_UP',
        changes:interestCents?[{id:'C',effectiveDate:'2026-01-20',type:'FORGIVE',interestCents}]:[]}
      const plan=t.evaluateServicingLoan(x).bills.filter(b=>b.remainingDueCents>0)
        .map(b=>({id:b.dueDate,effectiveDate:b.dueDate,amountCents:b.remainingDueCents}))
      const last=plan.at(-1)
      const run=(deposits,snapshotDate)=>t.evaluateServicingLoan({...x,deposits,snapshotDate}).summary
      const first=run([plan[0]],plan[0].effectiveDate)
      const quote=run(plan.slice(0,-1),last.effectiveDate).payoffQuoteCents
      const control=run([...plan.slice(0,-1),{...last,amountCents:quote}],last.effectiveDate)
      assert.deepEqual([control.payoffQuoteCents,control.unallocatedOverpaymentCents],[0,0])
      const paid=run(plan,last.effectiveDate), cert=t.certifyServicingLoan(x)
      console.log(principalCents,billingModel,interestCents,plan[0].amountCents,first.remainingPrincipalCents,
        last.amountCents,quote,paid.payoffQuoteCents,paid.unallocatedOverpaymentCents,cert.status)
      if(paid.payoffQuoteCents||paid.unallocatedOverpaymentCents||cert.status!=='CERTIFIED')process.exitCode=1
    }
    if (process.exitCode) throw new Error('Reporter check failed with exitCode ' + process.exitCode);
  } finally {
    process.exitCode = origExit;
  }
});
