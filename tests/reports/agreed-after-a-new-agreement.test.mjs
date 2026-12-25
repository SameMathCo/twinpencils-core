// A new agreement (`MODIFY` or `FREQUENCY`) starts on March 10. Two days later the customer and the lender agree something else:
// skip a payment, move a due date, pay less for two months, or add three payments. The bills must follow what was agreed last.
// The other way round too: what was agreed before March 10 for later months ended with the old schedule.
// Run:  node --test agreed-after-a-new-agreement.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = c => (c < 0 ? '-$' : '$') + (Math.abs(c) / 100).toFixed(2);
const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
const LOAN = {
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1000000, annualRatePct: 12, termMonths: 12, contractPaymentCents: 88849,
  convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO',
};
const pay = (id, day, amountCents = 88849) => ({ id, effectiveDate: day, amountCents });
const paid = [pay('F', '2026-02-01'), pay('M', '2026-03-01')];
const MODIFY = { id: 'C', effectiveDate: '2026-03-10', type: 'MODIFY', firstDueDate: '2026-04-01', payments: 10 };
const FREQUENCY = { id: 'C', effectiveDate: '2026-03-10', type: 'FREQUENCY', paymentFrequency: 'MONTHLY', firstDueDate: '2026-04-01' };
const skip = (dueDate, interest) => ({ id: 'S', effectiveDate: '2026-03-12', type: 'SKIP', dueDate, interest });
// What the bills of April, May, June and July ask. With `NEXT_BILL`, June also asks the interest of April 1 to May 1: about 1% of $7,600.
const LATER = {
  'April is skipped, AT_END': [skip('2026-04-01', 'AT_END'), ['04-01 $0.00', '05-01 $888.49', '06-01 $888.49', '07-01 $888.49']],
  'May is skipped, NEXT_PAYMENTS': [skip('2026-05-01', 'NEXT_PAYMENTS'), ['04-01 $888.49', '05-01 $0.00', '06-01 $888.49', '07-01 $888.49']],
  'May is skipped, WAIVED': [skip('2026-05-01', 'WAIVED'), ['04-01 $888.49', '05-01 $0.00', '06-01 $888.49', '07-01 $888.49']],
  'May is skipped, NEXT_BILL': [skip('2026-05-01', 'NEXT_BILL'), ['04-01 $888.49', '05-01 $0.00', '06-01 $964', '07-01 $888.49']],
  'April 1 moves to April 11': [{ id: 'D', effectiveDate: '2026-03-12', type: 'DUE_DATE', dueDate: '2026-04-01', newDueDate: '2026-04-11' }, ['04-11 $888.49', '05-11 $888.49', '06-11 $888.49', '07-11 $888.49']],
  '$500.00 in April and May': [{ id: 'Q', effectiveDate: '2026-03-12', type: 'PAYMENT', paymentCents: 50000, firstDueDate: '2026-04-01', lastDueDate: '2026-05-01' }, ['04-01 $500.00', '05-01 $500.00', '06-01 $888.49', '07-01 $888.49']],
  // $8,415.14 and $25.25 interest on March 10, 13 payments, first period 21 days
  'three more payments, new amount': [{ id: 'T', effectiveDate: '2026-03-12', type: 'TERM', addPayments: 3, payment: 'RECALCULATE' }, ['04-01 $693.53', '05-01 $693.53', '06-01 $693.53', '07-01 $693.53']],
};
const show = r => r.bills.filter(b => b.dueDate > '2026-03-12').slice(0, 4).map(b => `${b.dueDate.slice(5)} ${usd(b.totalDueCents)}`);
const same = (got, want) => assert.ok(got.length === want.length && want.every((w, i) => got[i].startsWith(w)), `\n  asked:  ${got.join(', ')}\n  agreed: ${want.join(', ')}`);

for (const billingModel of MODELS) for (const [name, [later, want]] of Object.entries(LATER)) {
  const loan = { ...LOAN, billingModel, deposits: paid, snapshotDate: '2026-03-20' };
  for (const agreed of [MODIFY, FREQUENCY])
    test(`${billingModel}, after ${agreed.type}: ${name}`, () => same(show(tp.evaluateServicingLoan({ ...loan, changes: [agreed, later] })), want));

  // The same loan and the same change, but the loan is handed over on the day of the new agreement (`closingSnapshot` as `opening`).
  test(`${billingModel}, handed over on the day of the MODIFY: ${name}`, () => {
    const s = tp.evaluateServicingLoan({ ...loan, snapshotDate: '2026-03-10', changes: [MODIFY] }).closingSnapshot;
    const next = { ...LOAN, billingModel, startDate: '2026-03-10', opening: s, principalCents: s.principalCents, termMonths: s.paymentsLeft, contractPaymentCents: s.regularPaymentCents, paymentFrequency: s.paymentFrequency };
    same(show(tp.evaluateServicingLoan({ ...next, deposits: [], changes: [later], snapshotDate: '2026-03-20' })), want);
  });
}

// The first payment of the new agreement is due on April 15, so all ten ask $892.60: $8,415.14, 35 days of interest to April 15 and the
// $25.25 from before. That next bill can be skipped. April 1 is no due date any more and can't be.
for (const billingModel of MODELS) {
  const run = later => tp.evaluateServicingLoan({ ...LOAN, billingModel, deposits: paid, snapshotDate: '2026-03-20', changes: [{ ...MODIFY, firstDueDate: '2026-04-15' }, later] });
  test(`${billingModel}, first payment moved to April 15: April 15 is skipped`, () => same(show(run(skip('2026-04-15', 'AT_END'))), ['04-15 $0.00', '05-15 $892.60', '06-15 $892.60', '07-15 $892.60']));
  test(`${billingModel}, first payment moved to April 15: April 1 is no due date any more`, () => assert.throws(() => run(skip('2026-04-01', 'AT_END')), /2026-04-01/));
}

// The customer pays every bill on its due date, up to `until`. Returns the payments and what each bill asked.
function paysAsAsked(input, until) {
  const deposits = [...paid], asked = [];
  for (let day = '2026-03-12', k = 0; k < 40; k++) {
    const seen = d => tp.evaluateServicingLoan({ ...input, deposits, snapshotDate: d });
    const next = seen(day).bills.find(b => b.dueDate > day);
    if (!next || next.dueDate > until) break;
    day = next.dueDate;
    const bill = seen(day).bills.find(b => b.dueDate === day);
    if (bill.totalDueCents > 0) deposits.push(pay(`P${k}`, day, bill.totalDueCents));
    const now = seen(day);
    asked.push({ day, asked: bill.totalDueCents, owed: now.summary.payoffQuoteCents, principal: now.summary.remainingPrincipalCents, closing: bill.closingBalanceCents });
  }
  return { deposits, asked };
}

// The new agreement has 15 payments, so it ends three months after the first one. June is skipped and its interest waits for the last bill.
for (const billingModel of MODELS) for (const agreed of [MODIFY, FREQUENCY]) test(`${billingModel}, after ${agreed.type} with 15 payments: the interest of the skipped June is paid with the new last bill`, () => {
  const { asked } = paysAsAsked({ ...LOAN, billingModel, changes: [{ ...agreed, payments: 15 }, skip('2026-06-01', 'AT_END')] }, '9999-12-31');
  assert.equal(asked.find(b => b.day === '2026-06-01').asked, 0);
  assert.equal(asked.at(-1).owed, 0, `left after the last bill: ${usd(asked.at(-1).owed)}`);
  for (const b of asked) assert.equal(b.principal, b.closing, `${b.day}: the bill leaves ${usd(b.closing)}, the loan has ${usd(b.principal)}`);
});

// What the new agreement replaced doesn't come back. In February something is agreed for June (and July). The new agreement of March 10
// replaces it: its bills ask $888.49 in June and July. On April 10 $100.00 is forgiven. The February agreement must change nothing any more.
const FORGIVE = { id: 'G', effectiveDate: '2026-04-10', type: 'FORGIVE', principalCents: 10000 };
const REPLACED = {
  'June skipped, WAIVED': { type: 'SKIP', dueDate: '2026-06-01', interest: 'WAIVED' },
  'June skipped, AT_END': { type: 'SKIP', dueDate: '2026-06-01', interest: 'AT_END' },
  '$500.00 in June and July': { type: 'PAYMENT', paymentCents: 50000, firstDueDate: '2026-06-01', lastDueDate: '2026-07-01' },
};
for (const billingModel of MODELS) for (const agreed of [MODIFY, FREQUENCY]) for (const [name, old] of Object.entries(REPLACED))
  test(`${billingModel}, replaced by a ${agreed.type}: ${name}`, () => {
    const see = changes => {
      const input = { ...LOAN, billingModel, changes }, { deposits, asked } = paysAsAsked(input, '2026-08-01');
      return [...asked.map(b => `${b.day} ${usd(b.asked)}`), `owed on August 15 ${usd(tp.evaluateServicingLoan({ ...input, deposits, snapshotDate: '2026-08-15' }).summary.payoffQuoteCents)}`].join(', ');
    };
    const ten = { ...agreed, payments: 10 };
    assert.equal(see([{ id: 'O', effectiveDate: '2026-02-10', ...old }, ten, FORGIVE]), see([ten, FORGIVE]));
  });

// On April 10 the lender adds $1,000.00 to the balance or takes $1,000.00 off. $7,610.81 was left on April 1 (a cent less is fine).
// Interest of May 1: DAILY and AMORTIZED 9 days on the old balance and 21 on the new one, MONTHLY the whole month on the new one.
const MAY = { 100000: { DAILY_SIMPLE_INTEREST: 8311, MONTHLY_ON_BALANCE: 8611, AMORTIZED: 8311 }, [-100000]: { DAILY_SIMPLE_INTEREST: 6911, MONTHLY_ON_BALANCE: 6611, AMORTIZED: 6911 } };
for (const billingModel of MODELS) for (const agreed of [MODIFY, FREQUENCY]) for (const amountCents of [100000, -100000])
  test(`${billingModel}, after ${agreed.type}: the balance changes by ${usd(amountCents)}`, () => {
    const r = tp.evaluateServicingLoan({ ...LOAN, billingModel, deposits: [...paid, pay('A', '2026-04-01')], changes: [agreed], balanceModifications: [{ id: 'B', effectiveDate: '2026-04-10', amountCents }], snapshotDate: '2026-04-20' });
    const open = r.bills.filter(b => b.dueDate > '2026-04-20'), principal = open.reduce((s, b) => s + b.scheduledPrincipalCents, 0);
    assert.equal(usd(open[0].scheduledInterestCents), usd(MAY[amountCents][billingModel]), 'interest of May 1');
    assert.equal(usd(principal), usd(r.summary.remainingPrincipalCents), 'the principal of all open bills and the principal that is owed');
  });
