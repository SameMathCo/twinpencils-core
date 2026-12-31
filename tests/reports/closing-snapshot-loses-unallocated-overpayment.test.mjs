// Issue #350: closingSnapshot loses the borrower's unallocated overpayment across all three installment models
import test from 'node:test';
import * as tp from '@samemathco/twinpencils-core'
await tp.init();
test('#350: closingSnapshot loses the borrowers unallocated overpayment across all three installment models', () => {
  const origExit = process.exitCode;
  process.exitCode = 0;
  try {
    for(const billingModel of ['DAILY_SIMPLE_INTEREST','MONTHLY_ON_BALANCE','AMORTIZED'])
    for(const [principalCents,annualRatePct,credit] of [[120000,12,1100],[278400,18,3200]]){
      const due=principalCents*(1200+annualRatePct)/1200
      const x={id:'L',name:'L',billingModel,principalCents,annualRatePct,termMonths:1,
        startDate:'2026-01-01',snapshotDate:'2026-02-10',contractPaymentCents:due,
        allocationStrategy:'FIFO',convention:'THIRTY_360',roundingMode:'ROUND_HALF_UP',
        deposits:[{id:'P',effectiveDate:'2026-02-01',amountCents:due},
                  {id:'Q',effectiveDate:'2026-02-10',amountCents:credit}]}
      const opening=tp.evaluateServicingLoan(x).closingSnapshot
      for(const amountCents of [0,credit-100]){
        const snapshotDate='2026-02-15'
        const extra=amountCents?[{id:'R',effectiveDate:snapshotDate,amountCents,isAdhocRefund:true}]:[]
        const full={...x,snapshotDate,deposits:[...x.deposits,...extra]}
        const resumed={...x,snapshotDate,opening,contractPaymentCents:opening.regularPaymentCents,deposits:extra}
        for (const input of [full,resumed]){
          const s=tp.evaluateServicingLoan(input).summary
          const got=[s.payoffQuoteCents,s.unallocatedOverpaymentCents]
          console.log(billingModel,credit,amountCents,input===full?'full':'resumed',got,tp.certifyServicingLoan(input).status)
          if(String(got)!==String([0,credit-amountCents]))process.exitCode=1
        }
      }
    }
    if (process.exitCode) throw new Error('Reporter check failed with exitCode ' + process.exitCode);
  } finally {
    process.exitCode = origExit;
  }
});
