// The small points of running list 17, one test each. Every test fails on 0.25.0 and on main (5b121bb).
//
// The loan, unless a test says otherwise: $10,000.00 at 12% for 12 months from 2026-01-01, $888.49 a month,
// MONTHLY_ON_BALANCE, THIRTY_360, FIFO, ROUND_HALF_UP, seen on April 10, 2026 with the bills of February, March and April paid.
//
// All loans made up.  Run:  node --test running-list-17.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';

await tp.init();

const usd = (cents) => (cents / 100).toFixed(2);
const pay = (effectiveDate, amountCents = 88_849, more = {}) => ({ id: `P-${effectiveDate}`, effectiveDate, amountCents, ...more });
const PAID = [pay('2026-02-01'), pay('2026-03-01'), pay('2026-04-01')];
const LOAN = (more = {}) => ({
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, contractPaymentCents: 88_849,
  billingModel: 'MONTHLY_ON_BALANCE', convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP',
  snapshotDate: '2026-04-10', deposits: PAID, ...more,
});
const run = (more) => tp.evaluateServicingLoan(LOAN(more));
// Refused, or taken with a warning: both are fine. Silence isn't.
const saysSomething = (more) => {
  let r;
  try { r = run(more); } catch { return true; }
  return (r.warnings ?? []).length > 0;
};
const MODELS = ['MONTHLY_ON_BALANCE', 'DAILY_SIMPLE_INTEREST', 'AMORTIZED'];

for (const billingModel of MODELS) {
  test(`1. events from before the hand-over aren't counted a second time (${billingModel})`, () => {
    const one = run({ billingModel });
    assert.equal(usd(one.summary.payoffQuoteCents), '7633.63');
    let next;
    try { next = run({ billingModel, opening: one.closingSnapshot }); } catch { return; } // refusing them is fine too
    const right = next.summary.payoffQuoteCents === one.summary.payoffQuoteCents;
    assert.ok(right || (next.warnings ?? []).length > 0, `$${usd(next.summary.payoffQuoteCents)}, and no warning`);
  });
}

for (const billingModel of MODELS) {
  test(`2. after a hand-over with unpaid bills, one period number means one bill (${billingModel})`, () => {
    const opening = run({ billingModel, deposits: [pay('2026-02-01')] }).closingSnapshot; // March and April are unpaid
    const bills = (more) => run({ billingModel, opening, deposits: [], ...more }).bills;
    const skippedPeriods = bills({ skippedPeriods: [3] }).find((b) => b.totalDueCents === 0).dueDate;
    const perTermFees = bills({ perTermFees: [{ period: 3, feeCents: 700 }] }).find((b) => b.scheduledFeesCents > 0).dueDate;
    const paymentOverrides = bills({ paymentOverrides: [{ period: 3, paymentCents: 95_000 }] }).find((b) => b.totalDueCents === 95_000).dueDate;
    const moved = bills({ dueDateOverrides: [{ period: 3, dueDate: '2026-07-09' }] }).map((b) => b.dueDate);
    const dueDateOverrides = bills({}).map((b) => b.dueDate).find((d) => !moved.includes(d));
    const one = skippedPeriods;
    assert.deepEqual({ skippedPeriods, perTermFees, paymentOverrides, dueDateOverrides }, { skippedPeriods: one, perTermFees: one, paymentOverrides: one, dueDateOverrides: one });
  });
}

for (const billingModel of ['MONTHLY_ON_BALANCE', 'DAILY_SIMPLE_INTEREST']) {
  test(`3. nothing paid until May 20, a change on May 10: the principal on the bills is the principal of the loan (${billingModel})`, () => {
    const principal = (change) => run({ billingModel, deposits: [], snapshotDate: '2026-05-20', changes: change ? [{ id: 'C', effectiveDate: '2026-05-10', ...change }] : [] })
      .bills.reduce((sum, b) => sum + b.scheduledPrincipalCents, 0);
    assert.deepEqual({
      'no change': usd(principal(null)),
      'SET_ASIDE of $1,000.00': usd(principal({ type: 'SET_ASIDE', principalCents: 100_000 })),
      'SET_ASIDE without an amount': usd(principal({ type: 'SET_ASIDE' })),
      'FORGIVE of $100.00': usd(principal({ type: 'FORGIVE', principalCents: 10_000 })),
      'TERM, 2 more payments': usd(principal({ type: 'TERM', addPayments: 2 })),
    }, { 'no change': '10000.00', 'SET_ASIDE of $1,000.00': '10000.00', 'SET_ASIDE without an amount': '10000.00', 'FORGIVE of $100.00': '9900.00', 'TERM, 2 more payments': '10000.00' });
  });
}

// Fee ledger: a $25.00 late fee of February 12 is paid with the payment of February 14, so $25.00 less goes to principal.
// On March 1 that has cost $0.25 of interest. On March 10 the $25.00 go back in cash, and the $0.25 are credited.
const CONTRACT = { startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, waterfall: 'INTEREST_FEES_PRINCIPAL', feeRules: tp.mergeFeeRules() };
const ledger = (events, asOf = '2026-03-31') => tp.replayFeeLedger({ version: 'fee-ledger.v1', loanId: 'L', asOf, contract: CONTRACT, events: events.map((e, i) => ({ ...e, sequence: i + 1 })) });
const LATE = [
  { id: 'F-1', effectiveDate: '2026-02-12', period: 1, type: 'fee_assess', feeCode: 'LATE_FEE', amountCents: 2_500 },
  { id: 'P-1', effectiveDate: '2026-02-14', period: 1, type: 'payment', amountCents: 88_849 },
  { id: 'P-2', effectiveDate: '2026-03-01', period: 2, type: 'payment', amountCents: 88_849 },
];

test('4. fee ledger: a fee that went back in cash, with its interest credited, is settled', () => {
  const credit = { id: 'I-1', effectiveDate: '2026-03-10', period: 2, type: 'interest_adjust', amountCents: -25, referenceFeeId: 'F-1', reason: 'FEE_REVERSAL_RETRO_INTEREST' };
  const status = (mode) => {
    const refund = { id: 'R-1', effectiveDate: '2026-03-10', period: 2, type: 'fee_refund', feeId: 'F-1', amountCents: 2_500, mode };
    return tp.compareFeeLedger(ledger([...LATE, refund, credit])).status;
  };
  assert.equal(status('CREDIT_TO_PRINCIPAL'), 'CLEAN_MATCH');
  assert.equal(status('CASH_REFUND'), 'CLEAN_MATCH');
});

test('5. fee ledger: reportedInterestAdjustCents is compared like the other three numbers', () => {
  const replay = ledger(LATE);
  const statement = { source: 'A', reportedEndingPrincipalCents: 844_039, reportedTotalInterestCents: 19_237, reportedNetFeesCents: 2_500, reportedInterestAdjustCents: 0 };
  assert.equal(tp.compareFeeLedger(replay, statement).status, 'CLEAN_MATCH');
  assert.equal(tp.compareFeeLedger(replay, { ...statement, reportedNetFeesCents: 2_600 }).status, 'SERVICER_DISCREPANCY');
  assert.equal(tp.compareFeeLedger(replay, { ...statement, reportedInterestAdjustCents: -10_000 }).status, 'SERVICER_DISCREPANCY');
});

test('6. fee ledger: a period that doesn\'t fit the date', () => {
  let r;
  try { r = ledger([{ id: 'P-1', effectiveDate: '2026-01-15', period: 5, type: 'payment', amountCents: 88_849 }], '2026-02-10'); } catch { return; }
  assert.notEqual(r.totals?.accruedInterestCents, 50_000, 'five months of interest, $500.00, for a payment of January 15');
});

test('7. money can\'t go back before it came', () => {
  const march = (more) => ({ deposits: [pay('2026-02-01'), pay('2026-03-01', 88_849, more)] });
  assert.ok(saysSomething(march({ refunds: [{ id: 'R', effectiveDate: '2026-02-20', amountCents: 88_849 }] })), 'a refund dated before its payment');
  assert.ok(saysSomething(march({ returnedDate: '2026-02-20' })), 'a payment returned before it was made');
});

test('7. more principal than there is: SET_ASIDE and FORGIVE of $50,000.00 with $7,610.80 left', () => {
  for (const type of ['SET_ASIDE', 'FORGIVE']) {
    assert.ok(saysSomething({ changes: [{ id: 'C', type, effectiveDate: '2026-04-05', principalCents: 5_000_000 }] }), type);
  }
});

test('7. a fee waived after it was paid: the $25.00 come off the loan, or something is said', () => {
  const deposits = [pay('2026-02-01'), pay('2026-03-01', 91_349), pay('2026-04-01')];
  const fee = { id: 'F', effectiveDate: '2026-02-15', amountCents: 2_500 };
  const kept = run({ deposits, fees: [fee] });
  const waived = run({ deposits, fees: [{ ...fee, waivedDate: '2026-04-05' }] });
  assert.ok(waived.summary.payoffQuoteCents < kept.summary.payoffQuoteCents || (waived.warnings ?? []).length > 0);
});

test('7. a fee rule without its amount, and a floor above the signed rate', () => {
  assert.ok(saysSomething({ deposits: [], lateFeeRule: { calculation: { mode: 'FLAT_CENTS' }, graceDays: 10 } }), 'FLAT_CENTS without flatCents: no late fee');
  assert.ok(saysSomething({ rateFloorBps: 1_500 }), 'rateFloorBps: 1500 on a loan signed at 12%: runs at 15%');
});

test('7. an APR of 0% isn\'t the answer when less is paid back than was lent', () => {
  const advances = [{ date: '2026-01-01', amountCents: 1_000_000 }];
  const payments = [{ date: '2026-07-01', amountCents: 400_000 }, { date: '2027-01-01', amountCents: 400_000 }];
  let r;
  try { r = tp.calculateDatedApr({ advances, payments }); } catch { return; }
  assert.ok(r.annualPercentageRatePct < 0, `${r.annualPercentageRatePct}%`);
});

test('7. evaluateServicingPortfolio: the same loan twice isn\'t counted twice', () => {
  let r;
  try { r = tp.evaluateServicingPortfolio([LOAN(), LOAN()]); } catch { return; } // verifyPortfolio says "Duplicate loan ID"
  assert.equal(usd(r.totals.remainingPrincipalCents), '7610.80');
});

test('8. totalScheduledFeesCents: a waived fee leaves the total, as a forgiven one does', () => {
  const total = (fee, changes = []) => run({ deposits: PAID.slice(0, 2), snapshotDate: '2026-03-28', fees: [{ id: 'F', effectiveDate: '2026-03-15', amountCents: 2_500, ...fee }], changes }).summary.totalScheduledFeesCents;
  assert.equal(total({}), 2_500);
  assert.equal(total({}, [{ id: 'C', type: 'FORGIVE', effectiveDate: '2026-03-20', feesCents: 2_500 }]), 0);
  assert.equal(total({ waivedDate: '2026-03-20' }), 0);
});
