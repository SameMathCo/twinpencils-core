// Issue #348: Resuming a loan after extra principal changes a certified RATE payoff or a previously set TERM installment
import test from 'node:test';
import * as t from '@samemathco/twinpencils-core'
await t.init();
test('#348: Resuming a loan after extra principal changes a certified RATE payoff or a previously set TERM installment', () => {
  const origExit = process.exitCode;
  process.exitCode = 0;
  try {
    for(const [principalCents,annualRatePct,contractPaymentCents] of [[120000,12,21000],[246000,18,43000]])
    for(const term of [false,true])for(const extra of [0,5000]){
      const cut=term?'2026-02-24':'2026-02-10'
      const billingModel=term?'DAILY_SIMPLE_INTEREST':'AMORTIZED'
      const x={id:'L',name:'L',principalCents,annualRatePct,contractPaymentCents,billingModel,
        convention:'THIRTY_360',allocationStrategy:'FIFO',roundingMode:'ROUND_HALF_UP',
        termMonths:6,startDate:'2026-01-01',snapshotDate:'2026-03-01',
        deposits:[{id:'A',effectiveDate:'2026-02-01',amountCents:contractPaymentCents}],
        changes:[{id:'C',effectiveDate:'2026-02-15',payment:'RECALCULATE',...(term?
        {type:'TERM',firstDueDate:'2026-04-01',addPayments:2}:{type:'RATE',annualRatePct:6})}]}
      if(extra)x.deposits.push({id:'B',effectiveDate:term?'2026-02-21':'2026-02-09',amountCents:extra,applyTo:['PRINCIPAL']})
      const first={...x,snapshotDate:cut,changes:term?x.changes:[]}
      const opening=t.evaluateServicingLoan(first).closingSnapshot
      const resumed={...x,opening,contractPaymentCents:opening.regularPaymentCents,changes:term?[]:x.changes,deposits:[]}
      const b=principalCents+Math.round(principalCents*annualRatePct/1200)-contractPaymentCents
      const i=annualRatePct/1200, plan=b+Math.round(b*i)-contractPaymentCents
      const expected=term?Math.round(plan*i/(1-(1+i)**-6)):
        b-extra+Math.round((b*annualRatePct*8+(b-extra)*(6*annualRatePct+16*6))/36000)
      for(const loan of [x,resumed]){
        const r=t.evaluateServicingLoan(loan)
        const amount=term?r.bills.find(b=>b.dueDate==='2026-04-01').totalDueCents:r.summary.payoffQuoteCents
        console.log(billingModel,principalCents,extra,loan===x?'full':'resumed',expected,amount,t.certifyServicingLoan(loan).status)
        if(amount!==expected) process.exitCode=1
      }
    }
    if (process.exitCode) throw new Error('Reporter check failed with exitCode ' + process.exitCode);
  } finally {
    process.exitCode = origExit;
  }
});
