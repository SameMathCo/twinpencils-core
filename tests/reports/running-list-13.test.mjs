// The open points of running list 13, one or more tests each. All of them fail on 0.23.0.
// Unless a test says otherwise: $10,000.00 at 12% for 12 months from January 1, 2026, THIRTY_360, FIFO, twelve bills of $888.49 (the last one $888.47).
// All loans made up.  Run:  node --test running-list-13.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = (c) => `$${(c / 100).toFixed(2)}`;
const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'], DAILY = MODELS.slice(0, 2);
const DUE = ['2026-02-01', '2026-03-01', '2026-04-01', '2026-05-01', '2026-06-01', '2026-07-01', '2026-08-01', '2026-09-01', '2026-10-01', '2026-11-01', '2026-12-01', '2027-01-01'];
const LOAN = (billingModel, more = {}) => ({ id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel,
  convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', earlyPaymentWindowDays: 0, deposits: [], ...more });
const paid = (days, amountCents = 88_849) => days.map((effectiveDate, i) => ({ id: `P${String(i + 1).padStart(2, '0')}`, effectiveDate, amountCents }));
const run = (loan, snapshotDate) => tp.evaluateServicingLoan({ ...loan, snapshotDate });
const open = (report) => report.bills.filter((b) => b.remainingDueCents > 0);
function certified(loan, snapshotDate) {
  const input = { ...loan, snapshotDate }, c = tp.certifyServicingLoan(input, tp.evaluateServicingLoan(input));
  assert.equal(c.status, 'CERTIFIED', c.invariants.filter((x) => !x.passed).map((x) => x.detail).join(' '));
}
/** The same loan handed over to a new run on `day`, as docs/INTEGRATION_GUIDE.md says. */
function handedOver(loan, day) {
  const opening = JSON.parse(JSON.stringify(run(loan, day).closingSnapshot)), { changes = [], deposits, ...terms } = loan;
  return { ...terms, startDate: day, opening, principalCents: opening.principalCents, termMonths: opening.paymentsLeft, contractPaymentCents: opening.regularPaymentCents,
    deposits: deposits.filter((d) => d.effectiveDate > day), changes: changes.filter((c) => c.effectiveDate > day) };
}

test('3. AMORTIZED with ALL_DUE_BILLS: one full payment the day after the last due date pays the February bill, as on the other two models', () => {
  const late = (m) => run(LOAN(m, { waterfallScope: 'ALL_DUE_BILLS', deposits: paid(['2027-01-02']) }), '2027-01-02').highlights.daysPastDue;
  assert.deepEqual(MODELS.map(late), [307, 307, 307]);
});

test('4. AMORTIZED with a late fee: the payoff of $638.56, paid as $319.28 and $319.28 on one day, closes the loan', () => {
  const loan = LOAN('AMORTIZED', { principalCents: 60_000, termMonths: 6, startDate: '2026-01-21', convention: 'ACTUAL_365', contractPaymentCents: 16_056,
    lateFeeRule: { graceDays: 10, calculation: { mode: 'PERCENT_OF_UNPAID', rateBps: 500 }, applyToLoan: true } });
  assert.equal(usd(run(loan, '2026-05-25').summary.payoffQuoteCents), '$638.56');
  assert.equal(usd(run({ ...loan, deposits: ['A', 'B'].map((id) => ({ id, effectiveDate: '2026-05-25', amountCents: 31_928 })) }, '2026-05-25').summary.payoffQuoteCents), '$0.00');
});

for (const m of DAILY) for (const [name, change] of [['RE_AGE with nothing missed', { type: 'RE_AGE' }], ['TERM +3 that keeps the payment', { type: 'TERM', addPayments: 3, payment: 'KEEP' }]]) {
  test(`5. ${m}: paid off on March 20, $5,000.00 sent back on May 10, then ${name}: the next bill stays`, () => {
    const start = LOAN(m, { deposits: paid(DUE.slice(0, 2)) }), amountCents = run(start, '2026-03-20').summary.payoffQuoteCents;
    const loan = { ...start, deposits: [...start.deposits, { id: 'ALL', effectiveDate: '2026-03-20', amountCents, refunds: [{ id: 'BACK', effectiveDate: '2026-05-10', amountCents: 500_000, mode: 'CASH_REFUND' }] }] };
    const next = (l) => { const b = open(run(l, '2026-05-26'))[0]; return `${b.dueDate} ${usd(b.remainingDueCents)}`; };
    assert.equal(next(loan), '2026-07-01 $85.52'); assert.equal(next({ ...loan, changes: [{ id: 'C', effectiveDate: '2026-05-25', ...change }] }), '2026-07-01 $85.52');
  });
}

for (const m of MODELS) test(`6. ${m}: interest and principal of the last bill add up to its total, also the day after its due date`, () => {
  const loan = LOAN(m, { deposits: [...paid(DUE.slice(0, 11)), { id: 'EXTRA', effectiveDate: '2026-07-10', amountCents: 10_000, applyTo: ['PRINCIPAL'] }] });
  for (const day of ['2027-01-01', '2027-01-02']) { const b = run(loan, day).bills.at(-1); assert.equal(usd(b.scheduledInterestCents + b.scheduledPrincipalCents), usd(b.totalDueCents), day); }
});

test('7. AMORTIZED: a $10.00 interest credit and one late payment: the payoff is right and the certificate passes', () => {
  const loan = LOAN('AMORTIZED', { principalCents: 100_000, termMonths: 4, startDate: '2027-01-26', convention: 'ACTUAL_365', interestAdjustments: [{ id: 'CREDIT', effectiveDate: '2027-02-28', amountCents: -1_000 }],
    deposits: [{ id: 'P', effectiveDate: '2027-05-30', amountCents: 25_619 }] });
  assert.equal(usd(run(loan, '2027-05-30').summary.payoffQuoteCents), '$759.90'); certified(loan, '2027-05-30');
});

test('8. AMORTIZED: an agreed payment, a late fee, one payment on June 19: whoever pays the listed bills pays what is owed', () => {
  const loan = LOAN('AMORTIZED', { principalCents: 100_000, termMonths: 6, startDate: '2027-01-19', convention: 'ACTUAL_365', contractPaymentCents: 25_726,
    lateFeeRule: { graceDays: 5, calculation: { mode: 'FLAT_CENTS', flatCents: 1_500 }, applyToLoan: true }, deposits: [{ id: 'P', effectiveDate: '2027-06-19', amountCents: 25_726 }] });
  certified(loan, '2027-06-20');
});

for (const [name, change] of [['SKIP with interest AT_END', { type: 'SKIP', dueDate: '2026-09-01', interest: 'AT_END' }],
  ['MODIFY', { type: 'MODIFY', firstDueDate: '2026-09-01', payments: 6, pastDueBills: 'KEEP', unpaidInterest: 'KEEP', annualRatePct: 12, paymentCents: 88_849 }]]) {
  test(`9. AMORTIZED: ${name} on August 1, all but $50.00 paid on August 2: the certificate passes`, () => {
    const start = LOAN('AMORTIZED', { changes: [{ id: 'C', effectiveDate: '2026-08-01', ...change }], deposits: paid(DUE.slice(0, 6)) });
    const loan = { ...start, deposits: [...start.deposits, { id: 'MOST', effectiveDate: '2026-08-02', amountCents: run(start, '2026-08-02').summary.payoffQuoteCents - 5_000 }] };
    assert.equal(usd(run(loan, '2026-08-02').summary.payoffQuoteCents), '$50.00'); certified(loan, '2026-08-02');
  });
}

for (const m of DAILY) test(`10. ${m}: the agreed payments are over, all principal is paid and a few cents of interest are left: a bill asks for them`, () => {
  const start = LOAN(m, { termMonths: 24, contractPaymentCents: 88_849, deposits: paid(DUE.map((d) => `${d.slice(0, 8)}11`)) });
  const loan = { ...start, deposits: [...start.deposits, { id: 'REST', effectiveDate: '2027-02-10', amountCents: run(start, '2027-02-10').summary.remainingPrincipalCents, applyTo: ['PRINCIPAL'] }] };
  const report = run(loan, '2027-02-10'), asked = open(report).reduce((sum, b) => sum + b.remainingDueCents, 0);
  assert.ok(report.summary.payoffQuoteCents > 0); assert.equal(usd(asked), usd(report.summary.payoffQuoteCents), 'what the bills ask');
});

for (const m of DAILY) test(`11. ${m}: $600.00 set aside, agreed payment $1,200.00, October missed, handed over on October 20: the same past due on November 20`, () => {
  const loan = LOAN(m, { contractPaymentCents: 120_000, changes: [{ type: 'SET_ASIDE', id: 'ASIDE', effectiveDate: '2026-02-10', principalCents: 60_000 }], deposits: paid(DUE.slice(0, 8), 120_000) });
  assert.equal(usd(run(handedOver(loan, '2026-10-20'), '2026-11-20').summary.totalPastDueCents), usd(run(loan, '2026-11-20').summary.totalPastDueCents));
});

test('12. MONTHLY_ON_BALANCE: a SKIP with extendTerm and a TERM +6, both agreed before the hand-over: the last bills stay', () => {
  const loan = LOAN('MONTHLY_ON_BALANCE', { contractPaymentCents: 88_849, deposits: [...paid(DUE.slice(0, 3)), { id: 'AHEAD', effectiveDate: '2026-05-01', amountCents: 200_000 }],
    changes: [{ type: 'SKIP', id: 'S', effectiveDate: '2026-05-06', dueDate: '2026-07-01', interest: 'NEXT_PAYMENTS', extendTerm: true }, { type: 'TERM', id: 'T', effectiveDate: '2026-05-10', addPayments: 6, payment: 'RECALCULATE' }] });
  const last = (l) => run(l, '2026-06-15').bills.slice(-3).map((b) => `${b.dueDate} ${usd(b.totalDueCents)}`).join(', ');
  assert.equal(last(handedOver(loan, '2026-06-15')), last(loan));
});
