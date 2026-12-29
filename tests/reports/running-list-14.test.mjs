// The open points of running list 14, one test each. All of them fail on 0.24.0.
// Unless a test says otherwise: $10,000.00 at 12% for 12 months from January 1, 2026, THIRTY_360, FIFO, ROUND_HALF_UP,
// twelve bills of $888.49 (the last one $888.47). All loans made up.  Run:  node --test running-list-14.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = (c) => `$${(c / 100).toFixed(2)}`;
const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'], DAILY = MODELS.slice(0, 2);
const DUE = ['2026-02-01', '2026-03-01', '2026-04-01', '2026-05-01', '2026-06-01', '2026-07-01', '2026-08-01', '2026-09-01', '2026-10-01', '2026-11-01', '2026-12-01', '2027-01-01'];
const LOAN = (billingModel, more = {}) => ({ id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel,
  convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', deposits: [], ...more });
/** The first `n` bills paid on their due dates. */
const paid = (n, amountCents = 88_849) => DUE.slice(0, n).map((effectiveDate, i) => ({ id: `P${String(i + 1).padStart(2, '0')}`, effectiveDate, amountCents }));
const FEE = { graceDays: 10, applyToLoan: true, calculation: { mode: 'FLAT_CENTS', flatCents: 2_500 } };
const run = (loan, snapshotDate) => tp.evaluateServicingLoan({ ...loan, snapshotDate });
const owed = (loan, day) => usd(run(loan, day).summary.payoffQuoteCents);
const open = (report) => report.bills.filter((b) => b.remainingDueCents > 0);
function certified(loan, snapshotDate) {
  const input = { ...loan, snapshotDate }, c = tp.certifyServicingLoan(input, tp.evaluateServicingLoan(input));
  assert.equal(c.status, 'CERTIFIED', `${loan.billingModel} ${snapshotDate}: ${c.invariants.filter((x) => !x.passed).map((x) => x.detail).join(' ')}`);
}
/** The same loan handed over to a new run on `day`, as docs/INTEGRATION_GUIDE.md says. */
function handedOver(loan, day) {
  const opening = JSON.parse(JSON.stringify(run(loan, day).closingSnapshot)), { changes = [], deposits, interestOnlyPeriods, ...terms } = loan;
  return { ...terms, startDate: day, opening, principalCents: opening.principalCents, termMonths: opening.paymentsLeft, contractPaymentCents: opening.regularPaymentCents,
    deposits: deposits.filter((d) => d.effectiveDate > day), changes: changes.filter((c) => c.effectiveDate > day) };
}
const MODIFY = (effectiveDate, firstDueDate, payments, annualRatePct, unpaidInterest = 'KEEP') => ({ id: 'M', type: 'MODIFY', effectiveDate, firstDueDate, payments, annualRatePct, pastDueBills: 'KEEP', unpaidInterest });

// With a patch in this list

test('1. A late fee rule and a MODIFY whose first bill is due on the day of an older unpaid bill: both bills can get a late fee', () => {
  for (const m of MODELS) {
    const r = run(LOAN(m, { deposits: paid(3), lateFeeRule: FEE, changes: [MODIFY('2026-05-01', '2026-05-01', 12, 6)] }), '2026-05-20');
    assert.deepEqual([usd(r.summary.totalPastDueCents), r.highlights.daysPastDue], ['$1470.70', 19], m);
  }
});

test('2. A MODIFY on the due date of an open bill, unpaid interest forgiven: $7,610.80 is owed and the certificate agrees', () => {
  for (const m of DAILY) {
    const loan = LOAN(m, { deposits: paid(3), changes: [MODIFY('2026-05-01', '2026-06-01', 8, 6, 'FORGIVE')] });
    assert.equal(owed(loan, '2026-05-01'), '$7610.80');
    certified(loan, '2026-05-01');
  }
});

test('3. A late fee rule and a MODIFY, seen on the day of the agreement: the certificate passes, as it does a day later', () => {
  for (const m of MODELS) certified(LOAN(m, { deposits: paid(2), lateFeeRule: FEE, changes: [MODIFY('2026-06-15', '2026-07-01', 12, 12)] }), '2026-06-15');
});

test('4. AMORTIZED, a MODIFY after a late fee was paid: the last bill is $193.42 of principal and $0.93 of interest', () => {
  const loan = LOAN('AMORTIZED', { principalCents: 100_000, deposits: paid(9, 8_885),
    fees: [{ id: 'F1', effectiveDate: '2026-03-12', amountCents: 1_500, kind: 'LATE' }, { id: 'F2', effectiveDate: '2026-10-12', amountCents: 10_000, kind: 'LATE' }],
    changes: [MODIFY('2026-10-15', '2026-11-15', 3, 12)] });
  const last = run(loan, '2026-10-20').bills.at(-1);
  assert.deepEqual([usd(last.scheduledPrincipalCents), usd(last.scheduledInterestCents)], ['$193.42', '$0.93']);
  certified(loan, '2026-10-20');
});

// No patch yet

test('5. MONTHLY_ON_BALANCE: half of July paid on June 21, handed over June 22, July 1 moved to July 10 on June 25: both runs owe the same', () => {
  const loan = LOAN('MONTHLY_ON_BALANCE', { contractPaymentCents: 88_849, deposits: [...paid(5), { id: 'E', effectiveDate: '2026-06-21', amountCents: 44_425 }],
    changes: [{ id: 'C', type: 'DUE_DATE', effectiveDate: '2026-06-25', dueDate: '2026-07-01', newDueDate: '2026-07-10' }] });
  const next = handedOver(loan, '2026-06-22'), days = ['2026-06-25', '2026-07-01', '2026-07-10', '2026-07-15', '2026-08-01', '2026-08-10'];
  assert.deepEqual(days.map((d) => owed(next, d)), days.map((d) => owed(loan, d)));
});

test('6. AMORTIZED with interest-only months, paid down to $0.04: the snapshot of August 11 can be handed over', () => {
  const loan = LOAN('AMORTIZED', { principalCents: 202_700, annualRatePct: 29.99, startDate: '2026-05-29', convention: 'ACTUAL_ACTUAL', interestOnlyPeriods: 7,
    deposits: [{ id: 'A', effectiveDate: '2026-06-29', amountCents: 5_163 }, { id: 'B', effectiveDate: '2026-07-13', amountCents: 202_752 },
      { id: 'C', effectiveDate: '2026-07-15', amountCents: 89_900, applyTo: ['PRINCIPAL'] }] });
  assert.equal(owed(handedOver(loan, '2026-08-11'), '2026-08-12'), owed(loan, '2026-08-12'));
});

test('7. AMORTIZED, August paid ahead on June 21, handed over June 22, the paid August bill moved to August 10: the next run takes it like one run', () => {
  const loan = LOAN('AMORTIZED', { deposits: [...paid(5), { id: 'E', effectiveDate: '2026-06-21', amountCents: 200_000 }],
    changes: [{ id: 'D', type: 'DUE_DATE', effectiveDate: '2026-06-25', dueDate: '2026-08-01', newDueDate: '2026-08-10' }] });
  assert.equal(owed(handedOver(loan, '2026-06-22'), '2026-08-15'), owed(loan, '2026-08-15'));
});

test('8. AMORTIZED with delinquencyThresholdCents 100: a bill with $0.03 left is not past due', () => {
  const loan = LOAN('AMORTIZED', { principalCents: 80_000, annualRatePct: 6, termMonths: 18, startDate: '2025-02-03', contractPaymentCents: 4_890, delinquencyThresholdCents: 100,
    deposits: [{ id: 'P', effectiveDate: '2025-12-03', amountCents: 50_000 }], interestAdjustments: [{ id: 'C', effectiveDate: '2025-11-09', amountCents: -600 }] });
  const small = run(loan, '2026-08-04').bills.filter((b) => b.remainingDueCents > 0 && b.remainingDueCents <= 100);
  assert.deepEqual(small.map((b) => [b.billNo, usd(b.remainingDueCents), b.daysPastDue, b.status]), small.map((b) => [b.billNo, usd(b.remainingDueCents), 0, b.status === 'PAST_DUE' ? 'not PAST_DUE' : b.status]));
  certified(loan, '2026-08-04');
});

test('9. MONTHLY_ON_BALANCE, RE_AGE with moveMissedToEnd false, then $888.49 on February 27: certified, as with moveMissedToEnd true', () => {
  const loan = (moveMissedToEnd) => LOAN('MONTHLY_ON_BALANCE', { changes: [{ id: 'R', type: 'RE_AGE', effectiveDate: '2026-02-20', moveMissedToEnd }],
    deposits: [{ id: 'P', effectiveDate: '2026-02-27', amountCents: 88_849 }] });
  assert.equal(owed(loan(false), '2026-02-27'), owed(loan(true), '2026-02-27'));
  certified(loan(false), '2026-02-27');
});

test('10. AMORTIZED, a MODIFY when all principal is on overdue bills and two late fees are unpaid: paying the listed bills closes the loan', () => {
  const loan = LOAN('AMORTIZED', { principalCents: 600_000, annualRatePct: 18, termMonths: 3, startDate: '2026-01-15', convention: 'ACTUAL_ACTUAL_ICMA',
    deposits: [{ id: 'P', effectiveDate: '2026-03-09', amountCents: 206_030 }],
    fees: [{ id: 'F1', effectiveDate: '2026-03-18', amountCents: 1_500, kind: 'LATE' }, { id: 'F2', effectiveDate: '2026-03-20', amountCents: 1_500, kind: 'LATE' }],
    changes: [MODIFY('2026-04-23', '2026-05-23', 4, 6)] });
  const listed = open(run(loan, '2026-04-23')).map((b, i) => ({ id: `Q${i}`, effectiveDate: b.dueDate > '2026-04-23' ? b.dueDate : '2026-04-23', amountCents: b.remainingDueCents }));
  assert.equal(owed({ ...loan, deposits: [...loan.deposits, ...listed] }, '2026-09-01'), '$0.00');
});

test('11. AMORTIZED, a write-down that ends the loan after a late fee: the certificate passes', () => {
  const loan = LOAN('AMORTIZED', { principalCents: 120_000, annualRatePct: 29.99, termMonths: 6, startDate: '2026-05-01', convention: 'ACTUAL_365',
    fees: [{ id: 'F', effectiveDate: '2026-07-06', amountCents: 2_500, kind: 'LATE' }],
    deposits: [['2026-06-01', 21_800], ['2026-07-25', 22_800], ['2026-08-01', 21_800], ['2026-09-01', 21_800], ['2026-10-01', 21_800], ['2026-10-06', 21_800]]
      .map(([effectiveDate, amountCents], i) => ({ id: `P${i}`, effectiveDate, amountCents })),
    balanceModifications: [{ id: 'W', effectiveDate: '2026-11-20', amountCents: -1_503 }] });
  assert.equal(owed(loan, '2026-11-20'), '$0.00');
  certified(loan, '2026-11-20');
});

test('12. AMORTIZED with unpaid late fees: a TERM or RATE agreed on June 15 leaves that day\'s payoff of $8,746.28 as it was', () => {
  const loan = LOAN('AMORTIZED', { deposits: paid(2), lateFeeRule: FEE });
  assert.equal(owed(loan, '2026-06-15'), '$8746.28');
  for (const c of [{ type: 'TERM', addPayments: 4, payment: 'RECALCULATE' }, { type: 'TERM', addPayments: 4, payment: 'KEEP' }, { type: 'RATE', annualRatePct: 6, payment: 'RECALCULATE' }])
    assert.equal(owed({ ...loan, changes: [{ id: 'C', effectiveDate: '2026-06-15', ...c }] }, '2026-06-15'), '$8746.28', `${c.type} ${c.payment}`);
});

test('13. DAILY_SIMPLE_INTEREST paid off on June 15, handed over December 20, a TERM +3 on January 1: the next run takes it like one run', () => {
  const base = LOAN('DAILY_SIMPLE_INTEREST', { deposits: paid(5) });
  const loan = { ...base, deposits: [...base.deposits, { id: 'Z', effectiveDate: '2026-06-15', amountCents: run(base, '2026-06-15').summary.payoffQuoteCents }],
    changes: [{ id: 'T', type: 'TERM', effectiveDate: '2027-01-01', addPayments: 3, payment: 'KEEP' }] };
  assert.equal(owed(handedOver(loan, '2026-12-20'), '2027-01-05'), owed(loan, '2027-01-05'));
});

test('14. DAILY_SIMPLE_INTEREST with KEEP_FRACTION near the end: the listed bills add up to the payoff', () => {
  const loan = LOAN('DAILY_SIMPLE_INTEREST', { principalCents: 2_315_109, annualRatePct: 3, termMonths: 18, startDate: '2025-11-21', convention: 'ACTUAL_365',
    interestRoundingRule: 'KEEP_FRACTION', contractPaymentCents: 197_531 });
  const due = run(loan, '2025-11-21').bills.map((b) => b.dueDate).filter((d) => d < '2026-11-21');
  loan.deposits = [...due.map((effectiveDate, i) => ({ id: `P${i}`, effectiveDate, amountCents: 197_531 })), { id: 'X', effectiveDate: '2026-03-11', amountCents: 6_800 }];
  const r = run(loan, '2026-12-06');
  assert.equal(usd(open(r).reduce((s, b) => s + b.remainingDueCents, 0)), usd(r.summary.payoffQuoteCents));
});

test('15. A MODIFY whose first due date is before its own effective date is refused', () => {
  for (const m of MODELS) assert.throws(() => run(LOAN(m, { deposits: paid(3), changes: [MODIFY('2026-05-01', '2026-04-15', 9, 6)] }), '2026-05-01'), m);
});
