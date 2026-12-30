// The open points of running list 15, one test each. All of them fail on 0.25.0.
// Unless a test says otherwise: $10,000.00 at 12% for 12 months from January 1, 2026, THIRTY_360, FIFO, ROUND_HALF_UP,
// twelve bills of $888.49 (the last one $888.47). All loans made up.  Run:  node --test running-list-15.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const P = 88_849, usd = (c) => `$${(c / 100).toFixed(2)}`;
const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
const DUE = ['2026-02-01', '2026-03-01', '2026-04-01', '2026-05-01', '2026-06-01', '2026-07-01', '2026-08-01', '2026-09-01', '2026-10-01', '2026-11-01', '2026-12-01', '2027-01-01'];
const LOAN = (billingModel, more = {}) => ({ id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel,
  convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', deposits: [], ...more });
/** The first `n` bills paid on their due dates. */
const paid = (n, amountCents = P) => DUE.slice(0, n).map((effectiveDate, i) => ({ id: `P${String(i + 1).padStart(2, '0')}`, effectiveDate, amountCents }));
const pay = (id, effectiveDate, amountCents) => ({ id, effectiveDate, amountCents });
const DATED = ['deposits', 'changes', 'fees', 'balanceModifications', 'interestAdjustments'];
/** One run that knows what was known on `day`. */
function run(loan, day) {
  const input = { ...loan, snapshotDate: day };
  for (const k of DATED) if (loan[k]) input[k] = loan[k].filter((e) => e.effectiveDate <= day);
  input.deposits = input.deposits.map(({ refunds = [], ...d }) => { const known = refunds.filter((r) => r.effectiveDate <= day); return known.length ? { ...d, refunds: known } : d; });
  return tp.evaluateServicingLoan(input);
}
/** The same loan handed over to a new run on `day`, as docs/INTEGRATION_GUIDE.md says. */
function handedOver(loan, day) {
  const opening = JSON.parse(JSON.stringify(run(loan, day).closingSnapshot));
  const next = { ...loan, startDate: day, opening, principalCents: opening.principalCents, termMonths: opening.paymentsLeft };
  for (const k of DATED) if (loan[k]) next[k] = loan[k].filter((e) => e.effectiveDate > day);
  return next;
}
const owed = (loan, day) => usd(run(loan, day).summary.payoffQuoteCents);
const late = (loan, day) => usd(run(loan, day).summary.totalPastDueCents);

test('1. AMORTIZED, part of a payment made ahead is sent back while a later payment stays: the next run owes what one run owes', () => {
  // April is paid ahead in full and half of May. The snapshot of March 8 says principal $7,166.56; without B and the refund it says $7,242.66
  const loan = LOAN('AMORTIZED', { deposits: [{ ...pay('A', '2026-02-01', 310_972), refunds: [{ id: 'R', effectiveDate: '2026-03-05', amountCents: P }] }, pay('B', '2026-03-01', P)] });
  const next = handedOver(loan, '2026-03-08');
  assert.equal(owed(loan, '2026-03-08'), '$7102.04');
  assert.equal(owed(next, '2026-03-08'), '$7102.04');
});

test('2. a late fee rule and a late fee already charged by hand: no second late fee for the same bill after a hand-over', () => {
  for (const m of MODELS) {
    const loan = LOAN(m, { deposits: paid(2), lateFeeRule: { graceDays: 10, applyToLoan: true, calculation: { mode: 'FLAT_CENTS', flatCents: 2_500 } }, fees: [{ id: 'F', effectiveDate: '2026-04-05', amountCents: 2_500, kind: 'LATE' }] });
    const next = handedOver(loan, '2026-04-06');
    assert.equal(owed(next, '2026-04-30'), owed(loan, '2026-04-30'), m);
  }
});

test('3. MONTHLY_ON_BALANCE, interest added to principal, handed over and paid in the same month: both runs owe the same', () => {
  const loan = LOAN('MONTHLY_ON_BALANCE', { deposits: [...paid(4), pay('Z', '2026-07-20', P)], changes: [{ id: 'C', type: 'ADD_TO_PRINCIPAL', effectiveDate: '2026-07-10', interestCents: 'ALL' }] });
  assert.equal(owed(handedOver(loan, '2026-07-15'), '2026-07-20'), owed(loan, '2026-07-20'));
});

test('4. DAILY_SIMPLE_INTEREST, three payments more with KEEP on a loan that is behind: no bill asks more than the agreed payment', () => {
  const loan = LOAN('DAILY_SIMPLE_INTEREST', { deposits: paid(4), changes: [{ id: 'T', type: 'TERM', effectiveDate: '2026-10-15', addPayments: 3, payment: 'KEEP' }] });
  const asked = run(loan, '2026-10-15').bills.map((b) => b.totalDueCents);
  assert.ok(Math.max(...asked) <= P, `the bills from November on: ${asked.slice(9).map(usd).join(', ')}`);
});

test('5. AMORTIZED, $100.00 lent after the last due date: as much past due in one run as after a hand-over', () => {
  const loan = LOAN('AMORTIZED', { deposits: paid(10), balanceModifications: [{ id: 'A', effectiveDate: '2027-01-10', amountCents: 10_000 }] });
  assert.equal(late(loan, '2027-02-15'), late(handedOver(loan, '2027-01-15'), '2027-02-15'));
});

test('6. WITHIN_BILLING_PERIOD, the rate changes inside a month: the bill charges what the days add up to, as the payment does', () => {
  // June 1 to June 15 at 12% and June 15 to July 1 at 8% on the same balance: $27.5034 + $20.9550 = $48.4584
  const loan = LOAN('DAILY_SIMPLE_INTEREST', { convention: 'ACTUAL_365', interestRoundingRule: 'WITHIN_BILLING_PERIOD', contractPaymentCents: 88_826, deposits: paid(6, 88_826), changes: [{ id: 'C', type: 'RATE', effectiveDate: '2026-06-15', annualRatePct: 8, payment: 'KEEP' }] });
  const july = run(loan, '2026-07-01');
  assert.equal(usd(july.bills[5].scheduledInterestCents), '$48.46');
  assert.equal(usd(july.depositTraces.at(-1).allocatedInterestCents), usd(july.bills[5].scheduledInterestCents));
});

test('6b. the same change seen on its own day: the certificate holds', () => {
  const loan = LOAN('DAILY_SIMPLE_INTEREST', { convention: 'ACTUAL_365', interestRoundingRule: 'WITHIN_BILLING_PERIOD', contractPaymentCents: 88_826, deposits: paid(5, 88_826), changes: [{ id: 'C', type: 'RATE', effectiveDate: '2026-06-15', annualRatePct: 8, payment: 'KEEP' }], snapshotDate: '2026-06-15' });
  const c = tp.certifyServicingLoan(loan);
  assert.equal(c.status, 'CERTIFIED', c.invariants.filter((x) => !x.passed).map((x) => x.detail).join(' '));
});

test('7. INTEREST, FEES, PRINCIPAL: a $25.00 fee is paid with the bill in all three models', () => {
  for (const m of MODELS) {
    const loan = LOAN(m, { allocationStrategy: 'CUSTOM_ORDER', customWaterfall: ['INTEREST', 'FEES', 'PRINCIPAL'], fees: [{ id: 'F', effectiveDate: '2026-01-20', amountCents: 2_500, kind: 'OTHER' }], deposits: [pay('A', '2026-02-01', P + 2_500)] });
    assert.equal(usd(run(loan, '2026-02-01').closingSnapshot.unpaidFeesCents), '$0.00', m);
  }
});

test('8. MONTHLY_ON_BALANCE, one payment for a late bill and part of the next: no bill shows more interest paid than it charged', () => {
  const r = run(LOAN('MONTHLY_ON_BALANCE', { principalCents: 1_200_000, deposits: [pay('A', '2026-02-20', 111_619)] }), '2026-02-20');
  for (const b of r.bills) assert.ok(b.paidInterestCents <= b.scheduledInterestCents, `${b.dueDate}: ${usd(b.paidInterestCents)} paid, ${usd(b.scheduledInterestCents)} charged`);
});

test('9. MONTHLY_ON_BALANCE, a MODIFY that keeps the open bills: paying them that day leaves the new plan as it is', () => {
  const plan = (deposits) => run(LOAN('MONTHLY_ON_BALANCE', { deposits, changes: [{ id: 'M', type: 'MODIFY', effectiveDate: '2026-06-15', firstDueDate: '2026-07-01', payments: 12, annualRatePct: 9, pastDueBills: 'KEEP', unpaidInterest: 'KEEP' }] }), '2026-06-15')
    .bills.filter((b) => b.dueDate > '2026-06-15').map((b) => usd(b.totalDueCents)).join(' ');
  assert.equal(plan([...paid(4), pay('Q', '2026-06-15', P)]), plan(paid(4)));
});
