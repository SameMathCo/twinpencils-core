// What was agreed before the hand-over and is still to come has to come along: a due date moved for a later bill, and the
// end of a temporary rate. The loan in one piece is the yardstick; the first tests have the amounts by hand.
import { test } from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
if (tp.init) await tp.init();

const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
const LOAN = {
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1000000, annualRatePct: 12, termMonths: 12, contractPaymentCents: 88849,
  convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO',
};
const usd = cents => '$' + (cents / 100).toFixed(2);
const see = (loan, snapshotDate) => tp.evaluateServicingLoan({ ...loan, deposits: loan.deposits.filter(p => p.effectiveDate <= snapshotDate), snapshotDate });
// Pays every bill until October on its due date, exactly as asked.
const payAsAsked = loan => {
  const deposits = [];
  for (let i = 0; i < 10; i++) {
    const b = see({ ...loan, deposits }, '2027-12-31').bills.find(b => b.remainingDueCents > 0 && b.dueDate < '2026-10-31');
    if (!b) break;
    deposits.push({ id: 'P' + b.dueDate, effectiveDate: b.dueDate, amountCents: b.remainingDueCents });
  }
  return { ...loan, deposits };
};
// The same loan in the next system: only the snapshot, and what happens after that day.
const handOver = (loan, day) => {
  const s = see(loan, day).closingSnapshot;
  const { changes, ...rest } = loan;
  return {
    ...rest, startDate: day, opening: s, principalCents: s.principalCents, termMonths: s.paymentsLeft,
    contractPaymentCents: s.regularPaymentCents, deposits: loan.deposits.filter(p => p.effectiveDate > day),
  };
};
const bills = (r, day) => r.bills.filter(b => b.dueDate > day).map(b => `${b.dueDate} ${usd(b.totalDueCents)}`);
const status = r => `${r.highlights.daysPastDue} days late, ${usd(r.summary.payoffQuoteCents)} owed`;
const DAYS = ['2026-05-20', '2026-06-01', '2026-06-10', '2026-06-20', '2026-07-10', '2026-08-20', '2026-09-20'];
const sameAsInOnePiece = (loan, next, day) => {
  assert.deepEqual(bills(see(next, day), day), bills(see(loan, day), day));
  for (const d of DAYS.filter(d => d > day)) assert.equal(`${d}: ${status(see(next, d))}`, `${d}: ${status(see(loan, d))}`);
  assert.equal(tp.certifyServicingLoan({ ...next, deposits: [], snapshotDate: day }).status, 'CERTIFIED');
};

const JUNE_15 = { id: 'D', type: 'DUE_DATE', effectiveDate: '2026-04-10', dueDate: '2026-06-01', newDueDate: '2026-06-15' };
const HALF_RATE = { id: 'T', type: 'RATE', effectiveDate: '2026-04-10', annualRatePct: 6, until: '2026-07-01', payment: 'KEEP' };

// 1. On April 10 lender and customer agree: the June payment is due on June 15. The customer pays it that day.
for (const billingModel of MODELS) test(`${billingModel}, June payment moved to June 15, handed over on April 20: on June 10 nothing is late`, () => {
  const loan = payAsAsked({ ...LOAN, billingModel, changes: [JUNE_15] });
  const r = see(handOver(loan, '2026-04-20'), '2026-06-10');
  assert.equal(r.bills.find(b => b.dueDate > '2026-05-31').dueDate, '2026-06-15');
  assert.equal(`${r.highlights.daysPastDue} days, ${usd(r.summary.totalPastDueCents)}`, '0 days, $0.00');
});

// 2. 6% instead of 12% from April 10 to July 1. By hand: $6,771.78 is open after May 1, a month at 6% is $33.86.
for (const billingModel of ['DAILY_SIMPLE_INTEREST', 'AMORTIZED']) test(`${billingModel}, 6% until July 1, handed over on May 10: June's bill has $33.86 of interest`, () => {
  const loan = payAsAsked({ ...LOAN, billingModel, changes: [HALF_RATE] });
  assert.equal(usd(see(handOver(loan, '2026-05-10'), '2026-05-10').bills[0].scheduledInterestCents), '$33.86');
});
// With RECALCULATE the payment is worked out again when the 6% ends, in the next system too.
for (const billingModel of MODELS) test(`${billingModel}, 6% and a new payment until June 1, handed over on April 20: from July on $882.04`, () => {
  const loan = payAsAsked({ ...LOAN, billingModel, changes: [{ ...HALF_RATE, effectiveDate: '2026-03-01', until: '2026-06-01', payment: 'RECALCULATE' }] });
  const asked = bills(see(handOver(loan, '2026-04-20'), '2026-04-20'), '2026-04-20');
  assert.deepEqual(asked.slice(0, 4), ['2026-05-01 $864.83', '2026-06-01 $864.83', '2026-07-01 $882.04', '2026-08-01 $882.04']);
  assert.equal(asked.at(-1), '2027-01-01 $882.03');
});

// 3. Every hand-over day, with and without a new due day for the bills after it, and two hand-overs in a row.
const AGREED = {
  'June payment moved to June 15': [JUNE_15],
  'June payment and all later ones moved to the 15th': [{ ...JUNE_15, dueDay: 15 }],
  'July payment moved to July 20': [{ ...JUNE_15, dueDate: '2026-07-01', newDueDate: '2026-07-20' }],
  'June payment moved twice': [JUNE_15, { ...JUNE_15, id: 'D2', effectiveDate: '2026-04-15', dueDate: '2026-06-15', newDueDate: '2026-06-25' }],
  'June payment moved, May skipped': [JUNE_15, { id: 'S', type: 'SKIP', effectiveDate: '2026-04-15', dueDate: '2026-05-01' }],
  'all payments from June on the 15th, August 15 skipped': [{ ...JUNE_15, dueDay: 15 }, { id: 'S', type: 'SKIP', effectiveDate: '2026-04-15', dueDate: '2026-08-15' }],
  '6% until July 1': [HALF_RATE],
  '6% until August 15': [{ ...HALF_RATE, until: '2026-08-15' }],
  '6% and a new payment until July 1': [{ ...HALF_RATE, payment: 'RECALCULATE' }],
  '6% until July 1, May skipped': [HALF_RATE, { id: 'S', type: 'SKIP', effectiveDate: '2026-04-15', dueDate: '2026-05-01' }],
};
for (const [what, changes] of Object.entries(AGREED)) for (const billingModel of MODELS) for (const day of ['2026-04-16', '2026-04-20', '2026-05-01', '2026-05-10']) {
  test(`${billingModel}, ${what}, handed over on ${day}: the same as in one piece`, () => {
    const loan = payAsAsked({ ...LOAN, billingModel, changes });
    sameAsInOnePiece(loan, handOver(loan, day), day);
  });
}
for (const [what, changes] of Object.entries(AGREED)) for (const billingModel of MODELS) test(`${billingModel}, ${what}, handed over on April 16 and again on April 25: the same as in one piece`, () => {
  const loan = payAsAsked({ ...LOAN, billingModel, changes });
  sameAsInOnePiece(loan, handOver(handOver(loan, '2026-04-16'), '2026-04-25'), '2026-04-25');
});
// 4. The next system may be given the change itself as well. It counts once.
for (const billingModel of MODELS) for (const change of [JUNE_15, HALF_RATE]) test(`${billingModel}, ${change.type}, handed over on April 20 and given again in \`changes\`: the same as in one piece`, () => {
  const loan = payAsAsked({ ...LOAN, billingModel, changes: [change] });
  sameAsInOnePiece(loan, { ...handOver(loan, '2026-04-20'), changes: [change] }, '2026-04-20');
});
