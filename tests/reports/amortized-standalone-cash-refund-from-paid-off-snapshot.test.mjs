// Issue #349: AMORTIZED certifies zero owed after a standalone cash refund from a paid-off snapshot
import test from 'node:test';
import * as tp from '@samemathco/twinpencils-core'
await tp.init();
test('#349: AMORTIZED certifies zero owed after a standalone cash refund from a paid-off snapshot', () => {
  const origExit = process.exitCode;
  process.exitCode = 0;
  try {
    for(const billingModel of ['AMORTIZED','DAILY_SIMPLE_INTEREST','MONTHLY_ON_BALANCE'])
    for(const [principalCents,annualRatePct,amountCents] of [[120000,12,10000],[278400,18,21800]]){
      const due=principalCents*(1200+annualRatePct)/1200
      const p={id:'P',effectiveDate:'2026-02-01',amountCents:due}
      const r={id:'R',effectiveDate:'2026-02-15',amountCents}
      const x={id:'L',name:'L',billingModel,principalCents,annualRatePct,termMonths:1,
        startDate:'2026-01-01',snapshotDate:p.effectiveDate,contractPaymentCents:due,
        allocationStrategy:'FIFO',convention:'THIRTY_360',roundingMode:'ROUND_HALF_UP',deposits:[p]}
      const opening=tp.evaluateServicingLoan(x).closingSnapshot
      const back={...r,isAdhocRefund:true}
      const cases={
        linked:{deposits:[{...p,refunds:[{...r,mode:'CASH_REFUND'}]}]},
        standalone:{deposits:[p,back]},
        resumed:{opening,contractPaymentCents:opening.regularPaymentCents,deposits:[back]}
      }
      for(const [label,more] of Object.entries(cases)){
        const input={...x,snapshotDate:r.effectiveDate,...more}
        const y=tp.evaluateServicingLoan(input), cert=tp.certifyServicingLoan(input)
        const got=[y.summary.payoffQuoteCents,y.highlights.daysPastDue,y.highlights.isPaidInFull,cert.status]
        console.log(label,billingModel,amountCents,got,cert.invariants.filter(i=>!i.passed).map(i=>i.id))
        if(String(got)!==String([amountCents,0,false,'CERTIFIED']))process.exitCode=1
      }
    }
    if (process.exitCode) throw new Error('Reporter check failed with exitCode ' + process.exitCode);
  } finally {
    process.exitCode = origExit;
  }
});
