// Issue #347: DSI adds a second backdated late fee when the borrower pays the March 15 quote
import test from 'node:test';
import * as tp from '@samemathco/twinpencils-core'
import assert from 'node:assert/strict'
await tp.init();
test('#347: DSI adds a second backdated late fee when the borrower pays the March 15 quote', () => {
  const origExit = process.exitCode;
  process.exitCode = 0;
  try {
    // A 95% principal-only payment leaves less than one monthly bill.
    // Check whether paying exactly the quote changes charges already dated in the past.
    let cases=0,failed=0
    for(const [principalCents,annualRatePct] of [[1000000,12],[600000,18]])
    for(const late of [false,true])
    for(const [snapshotDate,days] of [['2026-03-10',50],['2026-03-15',55]]){
      const rule={graceDays:10,calculation:{mode:'FLAT_CENTS',flatCents:1500},applyToLoan:true}
      const remaining=principalCents/20
      const loan={id:'L',name:'L',startDate:'2026-01-01',snapshotDate,principalCents,annualRatePct,termMonths:12,billingModel:'DAILY_SIMPLE_INTEREST',convention:'THIRTY_360',allocationStrategy:'FIFO',roundingMode:'ROUND_HALF_UP',...(late?{lateFeeRule:rule}:{}),deposits:[{id:'A',effectiveDate:'2026-01-20',amountCents:principalCents-remaining,applyTo:['PRINCIPAL']}]}
      const before=tp.evaluateServicingLoan(loan)
      const due=before.summary.payoffQuoteCents
      const interest=Math.round(principalCents*annualRatePct*19/36000)+Math.round(remaining*annualRatePct*days/36000)
      assert.equal(before.summary.accruedInterestToSnapshotCents,interest)
      assert.equal(due,remaining+interest+(late?1500:0))
      const paid={...loan,deposits:[...loan.deposits,{id:'Z',effectiveDate:snapshotDate,amountCents:due}]}
      const after=tp.evaluateServicingLoan(paid)
      const fees=r=>r.lateFees.map(l=>[l.dueDate,l.feeDate,l.chargedFeeCents])
      console.log(JSON.stringify({principalCents,late,snapshotDate,interest,due,before:fees(before),after:fees(after),balance:after.summary.payoffQuoteCents,cert:tp.certifyServicingLoan(loan).status,certAfter:tp.certifyServicingLoan(paid).status}))
      cases++
      if(after.summary.payoffQuoteCents!==0||after.summary.unallocatedOverpaymentCents||!after.highlights.isPaidInFull)failed++
    }
    console.log({cases,failed})
    if(failed)process.exitCode=1
    if (process.exitCode) throw new Error('Reporter check failed with exitCode ' + process.exitCode);
  } finally {
    process.exitCode = origExit;
  }
});
