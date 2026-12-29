// $10,000.00 at 12% for 12 months from January 1, 2026, THIRTY_360, FIFO, an agreed payment of $888.49.
// The borrower has already paid something toward the bill of June 1. On May 10 the payment is recalculated (RATE or TERM with payment: 'RECALCULATE').
// CALCULATION_SPEC: a RATE(RECALCULATE) "does not alter a future bill that is already partially or fully paid ahead". June 1 keeps asking for $888.49, the bills
// after it ask for the new payment. A loan that is handed over with closingSnapshot after the change has to ask for the same.
// The last part is about a PAYMENT that a later RECALCULATE replaced: it must not come back in the next run.
// All loans made up.  Run:  node --test a-hand-over-after-a-new-payment-amount.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = (c) => `$${(c / 100).toFixed(2)}`;
const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
const DUE = ['2026-02-01', '2026-03-01', '2026-04-01', '2026-05-01', '2026-06-01', '2026-07-01', '2026-08-01', '2026-09-01', '2026-10-01', '2026-11-01', '2026-12-01', '2027-01-01'];
const PAY = 88_849;
const LOAN = (billingModel, changes, amounts, more = {}) => ({ id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel, contractPaymentCents: PAY,
  convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', earlyPaymentWindowDays: 0, changes, deposits: amounts.map((amountCents, i) => ({ id: `P${i}`, effectiveDate: DUE[i], amountCents })), ...more });
const RATE = { type: 'RATE', id: 'R', effectiveDate: '2026-05-10', annualRatePct: 6, payment: 'RECALCULATE' };
const TERM = { type: 'TERM', id: 'T', effectiveDate: '2026-05-10', addPayments: 6, payment: 'RECALCULATE' };

/** The recipe of docs/INTEGRATION_GUIDE.md: the state on `day`, and what is dated after it. */
function handOver(loan, day) {
  const opening = JSON.parse(JSON.stringify(tp.evaluateServicingLoan({ ...loan, snapshotDate: day }).closingSnapshot));
  const { changes, deposits, ...terms } = loan;
  return { ...terms, startDate: day, opening, principalCents: opening.principalCents, termMonths: opening.paymentsLeft, contractPaymentCents: opening.regularPaymentCents,
    deposits: deposits.filter((d) => d.effectiveDate > day), changes: changes.filter((c) => c.effectiveDate > day) };
}
/** What is owed, what is past due, and what every open bill after `from` still asks for. */
function seen(loan, snapshotDate, from) {
  const input = { ...loan, snapshotDate }, r = tp.evaluateServicingLoan(input), c = tp.certifyServicingLoan(input, r);
  assert.equal(c.status, 'CERTIFIED', c.invariants.filter((x) => !x.passed).map((x) => x.detail).join(' '));
  const bills = r.bills.filter((b) => b.dueDate > from && b.remainingDueCents > 0).map((b) => `${b.dueDate} ${usd(b.remainingDueCents)}`);
  return `${usd(r.summary.payoffQuoteCents)} owed, ${usd(r.summary.totalPastDueCents)} past due, ${bills.join(', ')}`;
}
function same(loan, days, later) {
  for (const day of days) { const next = handOver(loan, day);
    for (const d of [day, ...later]) { const one = seen(loan, d, day), two = seen(next, d, day); assert.equal(two, one, `handed over ${day}, seen ${d}:\n${two} instead of\n${one}`); } }
}

const PLANS = {
  '$46.04 ahead (four payments of $900.00)': [90_000, 90_000, 90_000, 90_000],
  '$1,111.51 ahead ($2,000.00 on May 1)': [PAY, PAY, PAY, 200_000],
  'nothing ahead': [PAY, PAY, PAY, PAY],
};
for (const m of MODELS) for (const [plan, amounts] of Object.entries(PLANS)) for (const [name, change] of [['RATE 6%', RATE], ['TERM +6', TERM]]) {
  test(`${m}, ${name}, ${plan}: the bills after a hand-over`, () => {
    same(LOAN(m, [change], amounts), ['2026-05-10', '2026-05-20', '2026-05-31'], ['2026-06-01', '2026-07-15']);
  });
  test(`${m}, ${name}, ${plan}: the borrower pays every bill as one run lists it`, () => {
    const loan = LOAN(m, [change], amounts), bills = tp.evaluateServicingLoan({ ...loan, snapshotDate: '2026-05-20' }).bills.filter((b) => b.remainingDueCents > 0);
    const paid = { ...loan, deposits: [...loan.deposits, ...bills.map((b, i) => ({ id: `Q${String(i).padStart(2, '0')}`, effectiveDate: b.dueDate, amountCents: b.remainingDueCents }))] };
    const last = bills.at(-1).dueDate;
    for (const l of [paid, handOver(paid, '2026-05-20')]) { const r = tp.evaluateServicingLoan({ ...l, snapshotDate: last });
      assert.deepEqual([r.summary.payoffQuoteCents, r.summary.unallocatedOverpaymentCents], [0, 0], `owed and extra after the last bill (${l === paid ? 'one run' : 'handed over'})`); }
  });
}
for (const m of MODELS) test(`${m}: $842.45 of June 1 is left, before and after a hand-over`, () => {
  const loan = LOAN(m, [RATE], [90_000, 90_000, 90_000, 90_000]);
  for (const l of [loan, handOver(loan, '2026-05-10'), handOver(loan, '2026-05-20')]) assert.equal(usd(tp.evaluateServicingLoan({ ...l, snapshotDate: '2026-05-20' }).bills.find((b) => b.dueDate === '2026-06-01').remainingDueCents), '$842.45');
});

// The same with another change that is still ahead on the day of the hand-over.
const AHEAD = PLANS['$46.04 ahead (four payments of $900.00)'];
const ALSO = {
  'a SKIP of July agreed on May 6': { type: 'SKIP', id: 'S', effectiveDate: '2026-05-06', dueDate: '2026-07-01', interest: 'NEXT_PAYMENTS', extendTerm: true },
  'a SKIP of August agreed on May 15': { type: 'SKIP', id: 'S', effectiveDate: '2026-05-15', dueDate: '2026-08-01', interest: 'AT_END' },
  'the July due date moved on May 15': { type: 'DUE_DATE', id: 'D', effectiveDate: '2026-05-15', dueDate: '2026-07-01', newDueDate: '2026-07-11' },
};
for (const m of MODELS) for (const [also, change] of Object.entries(ALSO)) for (const [name, first] of [['RATE 6%', RATE], ['TERM +6', TERM]]) {
  test(`${m}, ${name}, $46.04 ahead, ${also}: the bills after a hand-over`, () => {
    const changes = [first, change].sort((a, b) => (a.effectiveDate < b.effectiveDate ? -1 : 1));
    same(LOAN(m, changes, AHEAD), ['2026-05-20', '2026-05-31'], ['2026-06-01', '2026-07-15']);
  });
}

// A PAYMENT without lastDueDate ends when a later RECALCULATE sets a new payment (#111). It must not come back after a hand-over.
const NEW_PAYMENT = { type: 'PAYMENT', id: 'P', effectiveDate: '2026-05-10', paymentCents: 95_000, firstDueDate: '2026-07-01' };
const REPLACED = {
  'PAYMENT $950.00 from July 1, then RATE 9%': [NEW_PAYMENT, { ...RATE, annualRatePct: 9, effectiveDate: '2026-05-18' }],
  'PAYMENT $950.00 from July 1, then TERM +6': [NEW_PAYMENT, { ...TERM, effectiveDate: '2026-05-18' }],
  'PAYMENT $950.00 from July 1, then RATE 6% until May 25': [NEW_PAYMENT, { ...RATE, effectiveDate: '2026-05-18', until: '2026-05-25' }],
};
const STILL_THERE = {
  'RATE 9%, then PAYMENT $950.00 from July 1': [{ ...RATE, annualRatePct: 9 }, { ...NEW_PAYMENT, effectiveDate: '2026-05-18' }],
  'PAYMENT $950.00 from July 1 to September 1, then RATE 9%': [{ ...NEW_PAYMENT, lastDueDate: '2026-09-01' }, { ...RATE, annualRatePct: 9, effectiveDate: '2026-05-18' }],
};
for (const m of MODELS) for (const [what, plans] of [['is replaced', REPLACED], ['still counts', STILL_THERE]]) for (const [name, changes] of Object.entries(plans)) {
  test(`${m}, ${name}: the $950.00 ${what}, in one run and after a hand-over`, () => {
    const loan = LOAN(m, changes, [PAY, PAY, PAY, PAY]), asks = (l) => tp.evaluateServicingLoan({ ...l, snapshotDate: '2026-05-28' }).bills.some((b) => b.dueDate >= '2026-07-01' && b.totalDueCents === 95_000);
    for (const l of [loan, handOver(loan, '2026-05-20'), handOver(loan, '2026-05-28')]) assert.equal(asks(l), what === 'still counts', `a bill of $950.00 (${l === loan ? 'one run' : `handed over ${l.startDate}`})`);
    if (!changes.some((c) => c.until)) same(loan, ['2026-05-20', '2026-05-28'], ['2026-06-01', '2026-07-15']); // after a temporary rate the last bill can be $0.01 off
  });
}
