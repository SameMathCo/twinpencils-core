// A change works out a new payment while bills are open. Paying those bills the same day must not move the new payment:
// 0.25.0 does this for most loans ("catching up overdue bills on a recalculation day never raises the new payment"). These are the others.
// $10,000.00 at 12% for 12 months from January 1, 2026, THIRTY_360, FIFO, ROUND_HALF_UP, $888.49 a month, unless a test says otherwise.
// "Later bills" are the ones due after the day of the change. All loans made up.
// Run:  node --test a-payment-on-the-day-the-payment-is-worked-out-again.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const P = 88_849, usd = (c) => `$${(c / 100).toFixed(2)}`;
const DUE = ['02', '03', '04', '05', '06', '07', '08', '09', '10', '11', '12'].map((m) => `2026-${m}-01`);
const paid = (n, cents = P) => DUE.slice(0, n).map((effectiveDate, i) => ({ id: `P${i + 1}`, effectiveDate, amountCents: cents }));
const LOAN = (o) => ({ id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel: 'DAILY_SIMPLE_INTEREST',
  convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', ...o });
const RATE = (effectiveDate, annualRatePct, payment = 'RECALCULATE') => ({ id: 'C', type: 'RATE', effectiveDate, annualRatePct, payment });
const TERM = (effectiveDate) => ({ id: 'T', type: 'TERM', effectiveDate, addPayments: 3, payment: 'RECALCULATE' });
const PRINCIPAL_FIRST = { allocationStrategy: 'CUSTOM_ORDER', customWaterfall: ['PRINCIPAL', 'INTEREST', 'FEES'] };

/** The later bills, seen on the day of the change after `cents` was paid that day (and `extra` to principal). The certificate must hold. */
function later(loan, cents, extra = 0) {
  const day = loan.changes[0].effectiveDate;
  const deposits = [...loan.deposits, ...(cents ? [{ id: 'Q', effectiveDate: day, amountCents: cents }] : []),
    ...(extra ? [{ id: 'X', effectiveDate: day, amountCents: extra, applyTo: ['PRINCIPAL'] }] : [])];
  const input = { ...loan, deposits, snapshotDate: day }, r = tp.evaluateServicingLoan(input), c = tp.certifyServicingLoan(input);
  assert.equal(c.status, 'CERTIFIED', `${usd(cents)} paid: ${c.invariants.filter((x) => !x.passed).map((x) => x.detail).join(' ')}`);
  return r.bills.filter((b) => b.dueDate > day).map((b) => usd(b.totalDueCents)).join(' ');
}
const dueNow = (loan) => { const day = loan.changes[0].effectiveDate, r = tp.evaluateServicingLoan({ ...loan, snapshotDate: day }); return r.bills.filter((b) => b.dueDate <= day).reduce((a, b) => a + b.remainingDueCents, 0); };
/** $0.01, half and all of what is due that day: the later bills are the same as with nothing paid. */
function same(loan, expected) {
  const due = dueNow(loan), nothing = later(loan, 0);
  if (expected) assert.equal(nothing, expected);
  for (const cents of [1, Math.round(due / 2), due]) assert.equal(later(loan, cents), nothing, `${loan.billingModel}, ${usd(cents)} of ${usd(due)} paid on ${loan.changes[0].effectiveDate}`);
}
const times = (n, amount) => Array(n).fill(amount).join(' ');

// Fail on 0.25.0. 1 to 4 were right on 0.24.0 (with nothing paid, or always).

test('1. AMORTIZED, an interest credit is open: the certificate holds, and the new payment stays', () => {
  const credit = { billingModel: 'AMORTIZED', deposits: paid(4), interestAdjustments: [{ id: 'I', effectiveDate: '2026-06-05', amountCents: -1_000 }] };
  same(LOAN({ ...credit, changes: [RATE('2026-06-10', 18)] }), `${times(6, '$904.65')} $894.65`);
  same(LOAN({ ...credit, changes: [TERM('2026-06-10')] }), `${times(9, '$631.16')} $621.17`);
});

test('2. AMORTIZED, the bill is due on the day of the change and a fee, interest or a credit is open', () => {
  const open = { fee: { fees: [{ id: 'F', effectiveDate: '2026-05-20', amountCents: 2_500, kind: 'OTHER' }] },
    interest: { interestAdjustments: [{ id: 'I', effectiveDate: '2026-05-20', amountCents: 300 }] }, credit: { interestAdjustments: [{ id: 'I', effectiveDate: '2026-05-20', amountCents: -1_000 }] } };
  const last = { fee: '$930.99', interest: '$908.99', credit: '$895.99' };
  for (const k of Object.keys(open)) same(LOAN({ billingModel: 'AMORTIZED', deposits: paid(4), ...open[k], changes: [RATE('2026-06-01', 18)] }), `${times(6, '$905.99')} ${last[k]}`);
});

test('3. DAILY_SIMPLE_INTEREST, all interest is added to principal and the term gets three payments more', () => {
  const add = { id: 'A', type: 'ADD_TO_PRINCIPAL', effectiveDate: '2026-06-15', interestCents: 'ALL' };
  same(LOAN({ deposits: paid(3), changes: [add, TERM('2026-06-15')] }), `${times(9, '$647.97')} $648.01`);
});

test('4. REDUCE_BY_INTEREST_SAVED: MONTHLY_ON_BALANCE, and principal first', () => {
  same(LOAN({ billingModel: 'MONTHLY_ON_BALANCE', deposits: paid(7), changes: [RATE('2026-10-15', 6, 'REDUCE_BY_INTEREST_SAVED')] }), '$881.50 $879.66 $899.82');
  // 24%: with $0.01 paid, 0.25.0 lists $917.71 $906.43 $919.84 $1712.35 $0.00
  const loan = LOAN({ annualRatePct: 24, ...PRINCIPAL_FIRST, deposits: paid(6, 94_560), changes: [RATE('2026-08-15', 6, 'REDUCE_BY_INTEREST_SAVED')] });
  assert.equal(later(loan, 0), '$910.99 $892.73 $905.86 $919.24 $827.83');
  assert.equal(later(loan, 1), later(loan, 0));
});

test('5. the payment reaches the next bill: the other bills stay the same, however much is paid ahead', () => {
  for (const [billingModel, bill] of [['DAILY_SIMPLE_INTEREST', '$898.63'], ['MONTHLY_ON_BALANCE', '$895.07']]) {
    const loan = LOAN({ billingModel, deposits: paid(7), changes: [RATE('2026-10-15', 18)] });
    for (const ahead of [1, 2_500, 10_000, 50_000]) assert.equal(later(loan, 177_698 + ahead).split(' ').slice(0, 2).join(' '), `$888.49 ${bill}`, `${billingModel}, ${usd(ahead)} ahead`);
  }
});

test('6. a payment to principal lowers the new payment from the first dollar', () => {
  // $10.00 less principal over 3 payments at 18% is $3.43 less a month
  const loan = LOAN({ deposits: paid(7), changes: [RATE('2026-10-15', 18)] }), first = (extra) => later(loan, 177_698, extra).split(' ')[0];
  assert.deepEqual([0, 1_000, 2_000, 5_000, 20_000].map(first), ['$895.20', '$891.77', '$888.35', '$878.07', '$826.68']);
});

test('7. MONTHLY_ON_BALANCE with partialMonths BY_DAYS', () => {
  same(LOAN({ billingModel: 'MONTHLY_ON_BALANCE', partialMonths: 'BY_DAYS', convention: 'ACTUAL_365', deposits: paid(6), changes: [RATE('2026-08-29', 26)] }), `${times(4, '$909.82')} $918.04`);
});

test('8. principal first', () => {
  same(LOAN({ ...PRINCIPAL_FIRST, deposits: paid(4), changes: [RATE('2026-06-15', 18)] }), `${times(6, '$850.62')} $1171.77`);
});

// Pass on 0.25.0, and must keep passing

test('bills caught up on the day of a RATE or TERM change: the new payment stays (question D of running list 14)', () => {
  for (const billingModel of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) for (const change of [RATE('2026-10-15', 18), TERM('2026-10-15')]) same(LOAN({ billingModel, deposits: paid(7), changes: [change] }));
});

test('nothing is due: $1,000.00 to principal that day still lowers the new payment', () => {
  for (const billingModel of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
    const loan = LOAN({ billingModel, deposits: paid(5), changes: [RATE('2026-06-10', 18)] }), cents = (s) => Number(s.split(' ')[0].slice(1)) * 100;
    assert.ok(cents(later(loan, 0)) - cents(later(loan, 0, 100_000)) > 15_000, billingModel);
  }
});

test('RATE with KEEP: every later bill but the last stays at $888.49', () => {
  for (const billingModel of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED']) {
    const loan = LOAN({ billingModel, deposits: paid(7), changes: [RATE('2026-10-15', 18, 'KEEP')] });
    for (const cents of [0, 1, P, 177_698]) assert.equal(later(loan, cents).split(' ').slice(0, 2).join(' '), '$888.49 $888.49', `${billingModel} ${usd(cents)}`);
  }
});
