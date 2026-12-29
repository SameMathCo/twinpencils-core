// A RATE or TERM change with payment: 'RECALCULATE' takes effect while two bills are open, and the borrower pays them that same day.
// The bills listed that day should still hold: paid as listed, nothing is past due afterwards and nothing is left at the end.
// This holds whichever way the question in the comment is answered (count the same-day payment in the new payment, or don't).
// $10,000.00 at 12% for 12 months from January 1, 2026, THIRTY_360, FIFO, ROUND_HALF_UP, $888.49 a month; the first seven bills paid on
// their due dates, the bills of September 1 and October 1 open; the change takes effect on October 15. All loans made up.
// Run:  node --test paid-on-the-day-of-a-recalculation.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = (c) => `$${(c / 100).toFixed(2)}`;
const DUE = ['2026-02-01', '2026-03-01', '2026-04-01', '2026-05-01', '2026-06-01', '2026-07-01', '2026-08-01'];
const RATE = { id: 'C', type: 'RATE', effectiveDate: '2026-10-15', annualRatePct: 18, payment: 'RECALCULATE' };
const TERM = { id: 'C', type: 'TERM', effectiveDate: '2026-10-15', addPayments: 3, payment: 'RECALCULATE' };
const FLAT = { graceDays: 10, applyToLoan: true, calculation: { mode: 'FLAT_CENTS', flatCents: 2_500 } };
const PCT = { graceDays: 10, applyToLoan: true, calculation: { mode: 'PERCENT_OF_UNPAID', rateBps: 500 } };
const LOAN = (billingModel, change, lateFeeRule) => ({ id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12,
  billingModel, convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', changes: [change], ...(lateFeeRule ? { lateFeeRule } : {}),
  deposits: DUE.map((effectiveDate, i) => ({ id: `P${i + 1}`, effectiveDate, amountCents: 88_849 })) });
const DAILY = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE'];
const next = (day) => new Date(Date.parse(day) + 864e5).toISOString().slice(0, 10);

/** Seen on `day`: the bills that are due are paid that day, the others on their due dates, each for what the bill asks. */
function paidAsListed(loan, day) {
  const r = tp.evaluateServicingLoan({ ...loan, snapshotDate: day }), open = r.bills.filter((b) => b.remainingDueCents > 0), on = {};
  for (const b of open) { const d = b.dueDate < day ? day : b.dueDate; on[d] = (on[d] ?? 0) + b.remainingDueCents; }
  const deposits = [...loan.deposits, ...Object.entries(on).map(([effectiveDate, amountCents], k) => ({ id: `Q${k + 1}`, effectiveDate, amountCents }))];
  return { loan: { ...loan, deposits }, listed: open.map((b) => `${b.dueDate.slice(5)} ${usd(b.remainingDueCents)}`), last: open.at(-1).dueDate };
}
/** Past due the day after the first bill that follows the change, and what is owed the day after the last bill. */
function after(loan, day) {
  const p = paidAsListed(loan, day);
  const nov = tp.evaluateServicingLoan({ ...p.loan, snapshotDate: '2026-11-02' }), end = tp.evaluateServicingLoan({ ...p.loan, snapshotDate: next(p.last) });
  return { pastDueNov2: usd(nov.summary.totalPastDueCents), leftAtEnd: usd(end.summary.payoffQuoteCents), listed: p.listed.join(', ') };
}
function certified(loan, day) {
  const input = { ...loan, snapshotDate: day }, c = tp.certifyServicingLoan(input, tp.evaluateServicingLoan(input));
  assert.equal(c.status, 'CERTIFIED', `${loan.billingModel} ${loan.changes[0].type} ${day}: ${c.invariants.filter((x) => !x.passed).map((x) => x.detail).join(' ')}`);
}

// Fail on 0.24.0

test('paid as listed on the day of the change, without a late fee rule: nothing past due on November 2', () => {
  for (const m of DAILY) for (const c of [RATE, TERM]) {
    const a = after(LOAN(m, c), '2026-10-15');
    assert.deepEqual([a.pastDueNov2, a.leftAtEnd], ['$0.00', '$0.00'], `${m} ${c.type}, listed ${a.listed}`);
  }
});

test('paid as listed on the day of the change, with a late fee rule: nothing past due, no new late fee, nothing left', () => {
  for (const m of DAILY) for (const c of [RATE, TERM]) for (const fee of [FLAT, PCT]) {
    const a = after(LOAN(m, c, fee), '2026-10-15');
    assert.deepEqual([a.pastDueNov2, a.leftAtEnd], ['$0.00', '$0.00'], `${m} ${c.type} ${fee.calculation.mode}, listed ${a.listed}`);
  }
});

test('the certificate holds on the day of the change', () => {
  for (const m of DAILY) for (const c of [RATE, TERM]) for (const fee of [FLAT, PCT]) certified(LOAN(m, c, fee), '2026-10-15');
});

// Pass on 0.24.0, and must keep passing

test('AMORTIZED: the bills listed on the day of the change hold', () => {
  for (const c of [RATE, TERM]) for (const fee of [null, FLAT, PCT]) {
    const loan = LOAN('AMORTIZED', c, fee), a = after(loan, '2026-10-15');
    assert.deepEqual([a.pastDueNov2, a.leftAtEnd], ['$0.00', '$0.00'], `${c.type} ${fee?.calculation.mode ?? 'no fee'}, listed ${a.listed}`);
    certified(loan, '2026-10-15');
  }
});

test('seen one day later, the bills hold in all three models', () => {
  for (const m of [...DAILY, 'AMORTIZED']) for (const c of [RATE, TERM]) for (const fee of [null, FLAT, PCT]) {
    const loan = LOAN(m, c, fee), a = after(loan, '2026-10-16');
    assert.deepEqual([a.pastDueNov2, a.leftAtEnd], ['$0.00', '$0.00'], `${m} ${c.type} ${fee?.calculation.mode ?? 'no fee'}, listed ${a.listed}`);
    certified(loan, '2026-10-16');
  }
});

test('RATE with payment KEEP on the day of the change: the bills hold', () => {
  for (const m of [...DAILY, 'AMORTIZED']) for (const fee of [null, FLAT, PCT]) {
    const loan = LOAN(m, { ...RATE, payment: 'KEEP' }, fee), a = after(loan, '2026-10-15');
    assert.deepEqual([a.pastDueNov2, a.leftAtEnd], ['$0.00', '$0.00'], `${m} ${fee?.calculation.mode ?? 'no fee'}, listed ${a.listed}`);
    certified(loan, '2026-10-15');
  }
});
