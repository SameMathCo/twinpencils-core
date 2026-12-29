// $10,000.00 at 12% for 12 months from January 1, 2026, THIRTY_360, FIFO, an agreed payment of $888.49. On May 10 the payment is recalculated (RATE or TERM with
// payment: 'RECALCULATE'). Days or weeks later something is agreed that keeps the payment: a SKIP, a DUE_DATE, or a TERM with payment: 'KEEP'.
// The new payment was set on May 10 with what was agreed by then. What is agreed later may not change it, and may not change a bill that was already due.
// All loans made up.  Run:  node --test a-later-change-after-a-recalculated-payment.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = (c) => `$${(c / 100).toFixed(2)}`;
const plus = (day, n) => new Date(Date.parse(day) + n * 864e5).toISOString().slice(0, 10);
const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
const DUE = ['2026-02-01', '2026-03-01', '2026-04-01', '2026-05-01', '2026-06-01', '2026-07-01', '2026-08-01', '2026-09-01', '2026-10-01', '2026-11-01', '2026-12-01', '2027-01-01'];
const PAY = 88_849;
const LOAN = (billingModel, paid, changes) => ({ id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel, contractPaymentCents: PAY,
  convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', earlyPaymentWindowDays: 0, changes, deposits: paid.map(([effectiveDate, amountCents], i) => ({ id: `P${String(i).padStart(2, '0')}`, effectiveDate, amountCents })) });

const RATE = { type: 'RATE', id: 'A', effectiveDate: '2026-05-10', annualRatePct: 6, payment: 'RECALCULATE' };
const TERM = { type: 'TERM', id: 'A', effectiveDate: '2026-05-10', addPayments: 6, payment: 'RECALCULATE' };
const longer = (day) => ({ type: 'TERM', id: 'B', effectiveDate: day, addPayments: 3, payment: 'KEEP' });
const move = (day, dueDate) => ({ type: 'DUE_DATE', id: 'B', effectiveDate: day, dueDate, newDueDate: plus(dueDate, 10) });
const skip = (day, dueDate, more = { interest: 'AT_END' }) => ({ type: 'SKIP', id: 'B', effectiveDate: day, dueDate, ...more });

const run = (loan, snapshotDate) => { const input = { ...loan, snapshotDate }, r = tp.evaluateServicingLoan(input), c = tp.certifyServicingLoan(input, r);
  assert.equal(c.status, 'CERTIFIED', c.invariants.filter((x) => !x.passed).map((x) => x.detail).join(' ')); return r; };
/** Every bill that asks for something else once `later` is agreed. Left out: a skipped bill and the last two bills, where the end of the loan really changes. */
function changed(m, paid, first, later) {
  const day = later.effectiveDate, before = run(LOAN(m, paid, [first]), day).bills, after = run(LOAN(m, paid, [first, later]), day).bills;
  return before.slice(0, -2).flatMap((b, i) => (later.type === 'SKIP' && b.dueDate === later.dueDate) || b.totalDueCents === after[i].totalDueCents ? [] : [`${b.dueDate} ${usd(b.totalDueCents)} became ${usd(after[i].totalDueCents)}`]);
}
/** The recipe of docs/INTEGRATION_GUIDE.md: the state on `day`, and what is dated after it. */
function handOver(loan, day) {
  const opening = JSON.parse(JSON.stringify(run(loan, day).closingSnapshot)), { changes, deposits, ...terms } = loan;
  return { ...terms, startDate: day, opening, principalCents: opening.principalCents, termMonths: opening.paymentsLeft, contractPaymentCents: opening.regularPaymentCents,
    deposits: deposits.filter((d) => d.effectiveDate > day), changes: changes.filter((c) => c.effectiveDate > day) };
}

const EXACT = DUE.slice(0, 4).map((d) => [d, PAY]), AHEAD = [...DUE.slice(0, 3).map((d) => [d, PAY]), ['2026-05-01', 200_000]];

// 1. June is paid exactly and on time. Moving the July due date on June 10 must not make June bigger, or the borrower late.
for (const m of MODELS) test(`${m}: June's $522.81 is paid on June 1; the July due date moves on June 10; nothing is past due`, () => {
  const loan = LOAN(m, [...EXACT, ['2026-06-01', 52_281]], [TERM, move('2026-06-10', '2026-07-01')]);
  for (const day of ['2026-06-10', '2026-06-20', '2026-07-05']) { const r = run(loan, day), june = r.bills.find((b) => b.dueDate === '2026-06-01');
    assert.deepEqual([usd(june.totalDueCents), usd(june.remainingDueCents), usd(r.summary.totalPastDueCents), r.highlights.daysPastDue], ['$522.81', '$0.00', '$0.00', 0], `seen ${day}: June's bill, left on it, past due, days`); }
});

// 2. The bills of the report, before and after the later agreement.
const NAMED = {
  'RATE 6% from July 1, then TERM +3 KEEP; every payment as billed': [EXACT, { ...RATE, firstDueDate: '2026-07-01' }, longer('2026-05-15')],
  'RATE 6%, then the July due date moves; every payment as billed': [EXACT, RATE, move('2026-05-15', '2026-07-01')],
  'TERM +6, then the July due date moves; every payment as billed': [EXACT, TERM, move('2026-05-15', '2026-07-01')],
  '$2,000.00 on May 1, RATE 6%, then a SKIP of August': [AHEAD, RATE, skip('2026-05-15', '2026-08-01')],
  '$2,000.00 on May 1, RATE 6%, then TERM +3 KEEP': [AHEAD, RATE, longer('2026-05-15')],
  '$2,000.00 on May 1, TERM +6, then TERM +3 KEEP': [AHEAD, TERM, longer('2026-05-15')],
};
for (const m of MODELS) for (const [name, [paid, first, later]] of Object.entries(NAMED)) test(`${m}: ${name}: the other bills stay as they were`, () => { assert.deepEqual(changed(m, paid, first, later), []); });

// 3. A payment that starts on July 1 or August 1 waits for that day, whatever is agreed in between.
for (const m of MODELS) for (const from of ['2026-07-01', '2026-08-01']) test(`${m}: a new payment from ${from} still starts there after TERM +3 KEEP`, () => {
  const bills = run(LOAN(m, EXACT, [{ ...RATE, firstDueDate: from }, longer('2026-05-15')]), '2026-05-15').bills;
  for (const b of bills.filter((x) => x.dueDate > '2026-05-01' && x.dueDate < from)) assert.equal(usd(b.totalDueCents), '$888.49', b.dueDate);
  assert.notEqual(usd(bills.find((b) => b.dueDate === from).totalDueCents), '$888.49', 'the first new payment');
});

// 4. The same loan handed over on May 12, between the two agreements: the next run cannot work out the May 10 payment again, so it shows what the bills should be.
for (const m of MODELS) for (const [name, first, later] of [['RATE 6% from July 1, TERM +3 KEEP', { ...RATE, firstDueDate: '2026-07-01' }, longer('2026-05-15')], ['RATE 6%, DUE_DATE', RATE, move('2026-05-15', '2026-07-01')], ['TERM +6, DUE_DATE', TERM, move('2026-05-15', '2026-07-01')], ['TERM +6, SKIP', TERM, skip('2026-05-15', '2026-08-01')]]) {
  test(`${m}: ${name}: one run asks for the same as a next run from May 12`, () => {
    const loan = LOAN(m, EXACT, [first, later]), open = (l) => run(l, '2026-05-15').bills.filter((b) => b.remainingDueCents > 0).slice(0, -2).map((b) => `${b.dueDate} ${usd(b.remainingDueCents)}`);
    assert.deepEqual(open(loan).slice(0, 6), open(handOver(loan, '2026-05-12')).slice(0, 6));
  });
}

// 5. The law: a change that keeps the payment changes no other bill.
const PLANS = { 'paid as billed': [...EXACT, ['2026-06-01', PAY]], '$900.00 each time': DUE.slice(0, 5).map((d) => [d, 90_000]), '12 days late': DUE.slice(0, 5).map((d) => [plus(d, 12), PAY]), 'nothing since April': EXACT.slice(0, 3) };
for (const m of MODELS) for (const [name, first] of Object.entries({ 'RATE 6%': RATE, 'RATE 6% from July 1': { ...RATE, firstDueDate: '2026-07-01' }, 'TERM +6': TERM, 'TERM +6 from July 1': { ...TERM, firstDueDate: '2026-07-01' } })) {
  test(`${m}, ${name}: a SKIP, a DUE_DATE or a TERM KEEP agreed later changes no other bill`, () => {
    const wrong = [];
    for (const [plan, paid] of Object.entries(PLANS)) for (const [day, i] of [['2026-05-15', 5], ['2026-06-10', 6]]) {
      for (const later of [skip(day, DUE[i + 1]), skip(day, DUE[i + 1], { interest: 'NEXT_PAYMENTS', extendTerm: true }), move(day, DUE[i]), longer(day)]) {
        const off = changed(m, paid, first, later); if (off.length) wrong.push(`${plan}, ${later.type} on ${day}: ${off[0]} (${off.length} bills)`); }
    }
    assert.deepEqual(wrong, []);
  });
}

// 6. Whoever pays every bill as listed after the later agreement owes nothing at the end and has nothing left over.
for (const m of MODELS) for (const [name, [paid, first, later]] of Object.entries(NAMED)) test(`${m}: ${name}: paying each bill as listed closes the loan`, () => {
  const loan = LOAN(m, paid, [first, later]), bills = run(loan, later.effectiveDate).bills.filter((b) => b.remainingDueCents > 0);
  const all = { ...loan, deposits: [...loan.deposits, ...bills.map((b, i) => ({ id: `Q${String(i).padStart(2, '0')}`, effectiveDate: b.dueDate, amountCents: b.remainingDueCents }))] };
  const r = run(all, bills.at(-1).dueDate); assert.deepEqual([usd(r.summary.payoffQuoteCents), usd(r.summary.unallocatedOverpaymentCents)], ['$0.00', '$0.00'], 'owed and extra after the last bill');
});
