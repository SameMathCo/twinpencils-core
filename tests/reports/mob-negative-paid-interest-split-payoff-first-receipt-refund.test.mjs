// Issue #351: MONTHLY_ON_BALANCE can report negative paid interest when refunding the first receipt of a split payoff
import test from 'node:test';
import * as tp from '@samemathco/twinpencils-core'
await tp.init();
test('#351: MONTHLY_ON_BALANCE can report negative paid interest when refunding the first receipt of a split payoff', () => {
  const origExit = process.exitCode;
  process.exitCode = 0;
  try {
    // For a split payoff, refund only part of the first receipt, which had
    // been exactly one monthly interest charge. Compare the second as control.
    const receipt=(id,amountCents)=>({id,amountCents,effectiveDate:'2026-01-20'})
    let cases=0,failed=0
    for(const [principalCents,annualRatePct] of [[1000000,12],[600000,18]]) {
      const charge=Math.round(principalCents*annualRatePct/1200)
      const earned=Math.round(principalCents*annualRatePct*19/36000)
      for(const creditUnusedDaysOnPayoff of ['SAME_DAY',true])for(const target of [0,1])for(const refund of [earned-1,earned,earned+1,earned+667]){
        const deposits=[receipt('A',charge),receipt('B',principalCents+earned-charge)]
        const snapshotDate='2026-01-25'
        deposits[target].refunds=[{id:'R',effectiveDate:snapshotDate,amountCents:refund}]
        const input={id:'L',name:'L',startDate:'2026-01-01',snapshotDate,principalCents,
          annualRatePct,termMonths:12,billingModel:'MONTHLY_ON_BALANCE',convention:'THIRTY_360',
          allocationStrategy:'FIFO',roundingMode:'ROUND_HALF_UP',
          partialMonths:{extraPrincipal:'BY_DAYS'},creditUnusedDaysOnPayoff,deposits}
        const {summary:s}=tp.evaluateServicingLoan(input)
        const c=tp.certifyServicingLoan(input)
        cases++
        if(s.payoffQuoteCents!==refund||c.status!=='CERTIFIED'){
          failed++
          console.log(JSON.stringify({principalCents,creditUnusedDaysOnPayoff,target,charge,earned,refund,
            paidInterest:s.totalPaidInterestCents,quote:s.payoffQuoteCents,status:c.status,
            failed:c.invariants.filter(i=>!i.passed).map(i=>i.id)}))
        }
      }
    }
    console.log({cases,failed})
    if(failed)process.exitCode=1
    if (process.exitCode) throw new Error('Reporter check failed with exitCode ' + process.exitCode);
  } finally {
    process.exitCode = origExit;
  }
});
