// Issue #352: A later FORGIVE change is counted as a small-balance write-off after a cash refund
import test from 'node:test';
import * as tp from '@samemathco/twinpencils-core'
await tp.init();
test('#352: A later FORGIVE change is counted as a small-balance write-off after a cash refund', () => {
  const origExit = process.exitCode;
  process.exitCode = 0;
  try {
    for(const billingModel of ['AMORTIZED','DAILY_SIMPLE_INTEREST','MONTHLY_ON_BALANCE'])
    for(const [principalCents,annualRatePct,cap,gap,refund,cut] of [
      [120000,12,500,500,10000,1000],[278400,18,850,849,21800,2150]
    ]){
      const due=principalCents*(1200+annualRatePct)/1200
      const x={id:'L',name:'L',principalCents,annualRatePct,termMonths:1,billingModel,
        allocationStrategy:'FIFO',convention:'THIRTY_360',roundingMode:'ROUND_HALF_UP',
        contractPaymentCents:due,smallBalanceCents:cap,startDate:'2026-01-01',
        snapshotDate:'2026-02-16',deposits:[{id:'p',effectiveDate:'2026-02-01',
        amountCents:due-gap,refunds:[{id:'r',mode:'CASH_REFUND',effectiveDate:'2026-02-15',amountCents:refund}]}]}
      const balance=refund+Math.round(refund*annualRatePct/36000)
      for (const principal of [0,cut]){
        const input={...x,changes:principal?[{id:'g',type:'FORGIVE',effectiveDate:x.snapshotDate,principalCents:principal}]:[]}
        const s=tp.evaluateServicingLoan(input).summary
        const got=[s.payoffQuoteCents,s.writtenOffSmallBalanceCents,s.totalForgivenCents]
        const want=[balance-principal,gap,principal]
        console.log(billingModel,principalCents,{got,want},tp.certifyServicingLoan(input).status)
        if(String(got)!==String(want))process.exitCode=1
      }
    }
    if (process.exitCode) throw new Error('Reporter check failed with exitCode ' + process.exitCode);
  } finally {
    process.exitCode = origExit;
  }
});
