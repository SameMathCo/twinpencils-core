// Issue #345: AMORTIZED certifies a same-day TERM payoff that leaves principal outstanding after an extra principal payment
import test from 'node:test';
import * as tp from '@samemathco/twinpencils-core'
await tp.init();
test('#345: AMORTIZED certifies a same-day TERM payoff that leaves principal outstanding after an extra principal payment', () => {
  const origExit = process.exitCode;
  process.exitCode = 0;
  try {
    // The amount reported at the snapshot should close the loan that day.
    // Change timing is isolated by paying the same principal in each pair.
    let cases=0,failed=0
    for(const [principalCents,annualRatePct] of [[1000000,12],[600000,18]])
    for(const snapshotDate of ['2026-01-25','2026-01-31'])
    for(const pct of [0,20]) for(const term of [false,true]){
     const changes=term?[{id:'C',effectiveDate:snapshotDate,type:'TERM',addPayments:6,payment:'RECALCULATE'}]:[]
     const deposits=pct?[{id:'A',effectiveDate:'2026-01-20',amountCents:principalCents*pct/100,applyTo:['PRINCIPAL']}]:[]
     const loan={id:'L',name:'L',startDate:'2026-01-01',snapshotDate,principalCents,annualRatePct,termMonths:12,billingModel:'AMORTIZED',convention:'THIRTY_360',allocationStrategy:'FIFO',roundingMode:'ROUND_HALF_UP',changes,deposits}
     const q=tp.evaluateServicingLoan(loan).summary.payoffQuoteCents
     const paid={...loan,deposits:[...deposits,{id:'Z',effectiveDate:snapshotDate,amountCents:q}]}
     const {summary:s,highlights:h}=tp.evaluateServicingLoan(paid)
     const c=tp.certifyServicingLoan(loan),d=tp.certifyServicingLoan(paid)
     console.log(principalCents,snapshotDate,pct,term,q,c.status,s.payoffQuoteCents,s.remainingPrincipalCents,s.totalPaidInterestCents,h.isPaidInFull,d.status,c.skippedChecks)
     cases++
     if(s.payoffQuoteCents!==0||!h.isPaidInFull||s.unallocatedOverpaymentCents||c.status!=='CERTIFIED'||d.status!=='CERTIFIED')failed++
    }
    console.log({cases,failed})
    if(failed)process.exitCode=1
    if (process.exitCode) throw new Error('Reporter check failed with exitCode ' + process.exitCode);
  } finally {
    process.exitCode = origExit;
  }
});
