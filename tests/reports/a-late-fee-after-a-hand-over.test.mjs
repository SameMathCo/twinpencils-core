// $10,000.00 at 12% for 12 months from January 1, 2026, THIRTY_360, FIFO, twelve payments of $888.49 (the last one $888.47),
// a lateFeeRule with applyToLoan. A loan that is handed over with closingSnapshot has to get the same late fees as in one run.
//   A. feesCountTowardDelinquency: true. One late payment, then every payment on time: one late fee, not a new one every month.
//   B. Every payment 20 days late: a late fee in percent of the last bill is not charged on the earlier late fees.
//   C. 5% of the payment: the part of a bill that was paid before the hand-over still counts as part of the payment.
// All loans made up.  Run:  node --test a-late-fee-after-a-hand-over.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = (c) => `$${(c / 100).toFixed(2)}`;
const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
const DUE = ['2026-02-01', '2026-03-01', '2026-04-01', '2026-05-01', '2026-06-01', '2026-07-01', '2026-08-01', '2026-09-01', '2026-10-01', '2026-11-01', '2026-12-01', '2027-01-01'];
const RULES = { '$15.00': { mode: 'FLAT_CENTS', flatCents: 1_500 }, '5% of what is unpaid': { mode: 'PERCENT_OF_UNPAID', rateBps: 500 }, '5% of the payment': { mode: 'PERCENT_OF_INSTALLMENT', rateBps: 500 } };
const pays = (n, day) => DUE.slice(0, n).map((d, i) => ({ id: `P${i}`, effectiveDate: day(d, i), amountCents: 88_849 }));
const LOAN = (billingModel, rule, graceDays, deposits, more = {}) => ({ id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel,
  convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', earlyPaymentWindowDays: 0, lateFeeRule: { graceDays, calculation: RULES[rule], applyToLoan: true }, deposits, ...more });

/** The recipe of docs/INTEGRATION_GUIDE.md: the state on `day`, and what is dated after it. */
function handOver(loan, day) {
  const opening = JSON.parse(JSON.stringify(tp.evaluateServicingLoan({ ...loan, snapshotDate: day }).closingSnapshot));
  return { ...loan, startDate: day, opening, principalCents: opening.principalCents, termMonths: opening.paymentsLeft, contractPaymentCents: opening.regularPaymentCents, deposits: loan.deposits.filter((d) => d.effectiveDate > day) };
}
/** Owed, past due, days late, and the late fees charged after `day`. */
function seen(loan, snapshotDate, day) {
  const input = { ...loan, snapshotDate }, r = tp.evaluateServicingLoan(input), c = tp.certifyServicingLoan(input, r);
  assert.equal(c.status, 'CERTIFIED', c.invariants.filter((x) => !x.passed).map((x) => x.detail).join(' '));
  const fees = r.lateFees.filter((f) => f.expectedFeeCents > 0 && f.feeDate > day).map((f) => `${f.dueDate} ${usd(f.expectedFeeCents)}`);
  return `${usd(r.summary.payoffQuoteCents)} owed, ${usd(r.summary.totalPastDueCents)} past due, ${r.highlights.daysPastDue} days late, late fees: ${fees.join(', ') || 'none'}`;
}
function same(loan, day, days) {
  const next = handOver(loan, day);
  for (const d of days) { const one = seen(loan, d, day), two = seen(next, d, day); assert.equal(two, one, `handed over ${day}, seen ${d}: ${two} instead of ${one}`); }
}

// A. February is paid on February 20. The late fee of February 12 is the only one.
const once = pays(9, (d, i) => (i ? d : '2026-02-20'));
for (const m of MODELS) for (const rule of Object.keys(RULES)) {
  test(`A ${m}, ${rule}, feesCountTowardDelinquency: one payment late, one late fee`, () => {
    const loan = LOAN(m, rule, 10, once, { feesCountTowardDelinquency: true });
    assert.equal(tp.evaluateServicingLoan({ ...loan, snapshotDate: '2026-10-20' }).lateFees.length, 1, 'late fees in one run');
    for (const day of ['2026-02-15', '2026-02-25', '2026-03-01', '2026-03-05']) same(loan, day, ['2026-03-20', '2026-06-20', '2026-10-20']);
  });
  test(`A ${m}, ${rule}, feesCountTowardDelinquency: handed over twice`, () => {
    const loan = LOAN(m, rule, 10, once, { feesCountTowardDelinquency: true });
    const two = handOver(handOver(loan, '2026-02-25'), '2026-05-10');
    assert.equal(seen(two, '2026-10-20', '2026-05-10'), seen(loan, '2026-10-20', '2026-05-10'));
  });
  test(`A ${m}, ${rule}, without feesCountTowardDelinquency: one payment late, one late fee`, () => {
    for (const day of ['2026-02-15', '2026-02-25', '2026-03-05']) same(LOAN(m, rule, 10, once), day, ['2026-03-20', '2026-06-20', '2026-10-20']);
  });
}

// B. Every payment comes on the 21st, five days after the late fee. The last bill isn't paid.
const late = pays(11, (d) => `${d.slice(0, 8)}21`);
for (const m of MODELS) for (const rule of Object.keys(RULES)) {
  test(`B ${m}, ${rule}: every payment 20 days late, the late fee of the last bill`, () => {
    for (const day of ['2026-04-20', '2026-06-25', '2026-10-05']) same(LOAN(m, rule, 15, late), day, ['2026-12-20', '2027-01-20', '2027-03-20']);
  });
}
test('B DAILY_SIMPLE_INTEREST, 5% of what is unpaid: $48.06 for the last bill', () => {
  const loan = LOAN('DAILY_SIMPLE_INTEREST', '5% of what is unpaid', 15, late);
  for (const l of [loan, handOver(loan, '2026-04-20'), handOver(loan, '2026-10-05')]) assert.equal(tp.evaluateServicingLoan({ ...l, snapshotDate: '2027-02-20' }).lateFees.at(-1).expectedFeeCents, 4_806);
});

// C. $500.00 of the bill of March 1 is paid on time, the rest not before the late fee.
const part = [{ id: 'P0', effectiveDate: '2026-02-01', amountCents: 88_849 }, { id: 'P1', effectiveDate: '2026-03-01', amountCents: 50_000 }, { id: 'P2', effectiveDate: '2026-03-25', amountCents: 38_849 }];
for (const m of MODELS) for (const rule of Object.keys(RULES)) {
  test(`C ${m}, ${rule}: $500.00 of a bill paid before the hand-over`, () => {
    for (const day of ['2026-03-01', '2026-03-05', '2026-03-11']) same(LOAN(m, rule, 15, part), day, ['2026-03-20', '2026-03-28', '2026-04-10']);
  });
}
