// MONTHLY_ON_BALANCE with regularPaymentsCountFrom: 'DUE_DATE'. A borrower who pays every open bill on its due date must pay the same interest
// as with 'RECEIVED': nothing is late, so there is nothing to forgive. And the open bills, paid on their due dates, must close the loan.
// $10,000.00 at 12% from January 1, 2026, THIRTY_360, FIFO, ROUND_HALF_UP, unless a test says otherwise. All loans made up.
// Run:  node --test pay-every-bill-on-its-due-date.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const LOAN = { id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel: 'MONTHLY_ON_BALANCE', partialMonths: 'BY_DAYS',
  regularPaymentsCountFrom: 'DUE_DATE', convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP' };
const pays = (...list) => list.map(([effectiveDate, amountCents], i) => ({ id: `P${i + 1}`, effectiveDate, amountCents }));
const see = (loan, snapshotDate, deposits) => tp.evaluateServicingLoan({ ...loan, snapshotDate, deposits: deposits.filter((d) => d.effectiveDate <= snapshotDate) });
const interest = (r) => r.summary.totalPaidInterestCents + r.summary.accruedInterestToSnapshotCents;
const whyNot = (loan, snapshotDate, deposits) => tp.certifyServicingLoan({ ...loan, snapshotDate, deposits }).invariants.filter((x) => !x.passed).map((x) => x.detail).join(' ');

// first the given payments, then everything that is due on every due date
function everyBillOnTime(loan, first) {
  const deposits = [...first], due = see(loan, loan.startDate, []).bills.map((b) => b.dueDate);
  for (const day of due) {
    const open = see(loan, day, deposits).bills.filter((b) => b.dueDate <= day).reduce((sum, b) => sum + b.remainingDueCents, 0);
    if (open > 0) deposits.push({ id: `B${day}`, effectiveDate: day, amountCents: open });
    deposits.sort((a, b) => (a.effectiveDate < b.effectiveDate ? -1 : a.effectiveDate > b.effectiveDate ? 1 : 0));
  }
  return { deposits, end: see(loan, due.at(-1), deposits) };
}
// what is still owed (or left over, below zero) when the open bills are paid as they are listed on `day`
function afterTheList(loan, day, deposits) {
  const list = see(loan, day, deposits).bills.filter((b) => b.remainingDueCents > 0).map((b, i) => ({ id: `F${i}`, effectiveDate: b.dueDate > day ? b.dueDate : day, amountCents: b.remainingDueCents }));
  const end = see(loan, list.at(-1).effectiveDate, [...deposits, ...list]);
  return end.summary.payoffQuoteCents - end.summary.unallocatedOverpaymentCents;
}

test('$888.49 on January 10, the March bill on March 1: March is charged on $8,407.92 (fails on 0.25.0)', () => {
  const paid = pays(['2026-01-10', 88_849], ['2026-03-01', 88_849]), april = see(LOAN, '2026-04-01', paid);
  // January 9 days on $10,000.00 and 21 days on $9,111.51: 30.00 + 63.78 = $93.78. February on $9,111.51: $91.12. The March bill pays both: $184.90 interest, $703.59 principal
  assert.equal(april.summary.remainingPrincipalCents, 1_000_000 - 88_849 - 70_359);
  assert.equal(april.summary.accruedInterestToSnapshotCents, Math.round(840_792 * 0.01)); // $84.08
});

test('every open bill paid on its due date: DUE_DATE charges what RECEIVED charges (fails on 0.25.0)', () => {
  for (const partialMonths of ['BY_DAYS', 'WHOLE']) for (const first of [[], [['2026-01-10', 88_849]], [['2026-01-10', 100_000]], [['2026-01-10', 200_000]], [['2026-01-25', 88_849]], [['2026-01-25', 200_000]], [['2026-03-10', 500_000]]]) {
    const [a, b] = ['RECEIVED', 'DUE_DATE'].map((regularPaymentsCountFrom) => everyBillOnTime({ ...LOAN, partialMonths, regularPaymentsCountFrom }, pays(...first)).end);
    assert.equal(b.summary.payoffQuoteCents, 0);
    assert.equal(interest(b), interest(a), `${partialMonths}, first ${JSON.stringify(first)}`);
  }
});

test('part of a bill paid early: the open bills, paid on their due dates, close the loan (fails on 0.25.0)', () => {
  const three = { ...LOAN, termMonths: 3 };
  assert.equal(see(three, '2026-01-18', pays(['2026-01-17', 80_000])).summary.payoffQuoteCents, 930_000); // $10,000.00 + $100.00 for January - $800.00
  assert.equal(afterTheList(three, '2026-01-18', pays(['2026-01-17', 80_000])), 0);
  const a = { ...LOAN, startDate: '2026-07-08', principalCents: 1_087_000, termMonths: 16, partialMonths: 'WHOLE' };
  assert.equal(afterTheList(a, '2026-11-04', pays(['2026-08-07', 100_000], ['2026-09-14', 80_000], ['2026-10-25', 80_000])), 0);
  const b = { ...LOAN, startDate: '2026-10-26', principalCents: 2_733_000, termMonths: 31, earlyPaymentWindowDays: 20 };
  assert.equal(afterTheList(b, '2027-01-21', pays(['2026-11-14', 100_000], ['2027-01-06', 110_000])), 0);
});

test('a credit of $30.00 while $100.00 of interest is open: April 10 is $9,197.58 (fails on 0.25.0)', () => {
  // three payments, nothing paid by February 10, $1,000.00 on February 20
  const credit = (interestAdjustmentCreditToPrincipal) => ({ ...LOAN, partialMonths: 'WHOLE', termMonths: 3, interestAdjustmentCreditToPrincipal, interestAdjustments: [{ id: 'A', effectiveDate: '2026-02-10', amountCents: -3_000, reason: 'correction' }] });
  const paid = pays(['2026-02-20', 100_000]);
  // the bills on time: February 1 leaves $6,699.78; March 1 pays $67.00 - $30.00 of interest and $3,363.22 of principal and leaves $3,336.56; April 1 charges $33.37.
  // Interest $100.00 + $67.00 + $33.37 - $30.00 = $170.37, $70.00 of it paid on February 20; then 9 days on all principal, $9,070.00: $27.21
  for (const toPrincipal of [true, false]) {
    const r = see(credit(toPrincipal), '2026-04-10', paid);
    assert.equal(r.summary.remainingPrincipalCents, 907_000);
    assert.equal(r.summary.payoffQuoteCents, 907_000 + 10_037 + 2_721, `interestAdjustmentCreditToPrincipal: ${toPrincipal}`);
    assert.equal(whyNot(credit(toPrincipal), '2026-04-10', paid), '');
  }
});

test('a fee in a bill is not principal: $192.37 of interest by March 1, bill paid or not (fails on 0.25.0)', () => {
  // the bill of $888.49 is $100.00 of interest, a fee of $25.00 and $763.49 of principal, so February is charged on $9,236.51: $92.37
  const loan = { ...LOAN, partialMonths: 'WHOLE', perTermFees: [{ period: 1, feeCents: 2_500 }] };
  for (const paid of [[['2026-02-01', 88_849]], [['2026-02-14', 88_849]], []]) assert.equal(interest(see(loan, '2026-03-01', pays(...paid))), 19_237, JSON.stringify(paid));
});

test('$1,700.00 on January 10 and nothing after: $8,602.16 on April 20, also when the loan is moved to a new system on the way (fails on 0.25.0)', () => {
  // January 9 days on $10,000.00 and 21 on $8,300.00: $88.10. February $83.00. The payment covered all but $76.98 of the first two bills, and $171.10 of interest is unpaid on March 1:
  // the open bill is all interest, so March is charged on $8,300.00 too: $83.00. April 1: $76.98 + $888.49 - $254.10 of interest = $711.37 of principal is billed, 19 days on $7,588.63: $48.06
  const paid = pays(['2026-01-10', 170_000]);
  assert.equal(see(LOAN, '2026-04-20', paid).summary.payoffQuoteCents, 830_000 + 25_410 + 4_806);
  for (const day of ['2026-01-10', '2026-02-01', '2026-02-20', '2026-03-01', '2026-03-10', '2026-03-31', '2026-04-01', '2026-04-10']) {
    const opening = see(LOAN, day, paid).closingSnapshot;
    const moved = { ...LOAN, principalCents: opening.principalCents, termMonths: opening.paymentsLeft, contractPaymentCents: opening.regularPaymentCents, opening };
    assert.equal(see(moved, '2026-04-20', []).summary.payoffQuoteCents, 860_216, `moved on ${day}`);
  }
});

test('a late bill still costs no extra interest (passes on 0.25.0, and must keep passing)', () => {
  const due = see(LOAN, '2026-01-01', []).bills.map((b) => [b.dueDate, b.remainingDueCents]).slice(0, 6), late = due.map(([d, a], i) => [i % 2 ? d : `${d.slice(0, 8)}14`, a]);
  const [a, b] = [due, late].map((list) => see(LOAN, '2026-07-20', pays(...list)));
  assert.equal(b.summary.payoffQuoteCents, a.summary.payoffQuoteCents);
  assert.equal(interest(b), interest(a));
});

test('150 made-up loans: on time costs the same, and the open bills close the loan (fails on 0.25.0)', () => {
  let s = 104_729; const R = () => (s = (s * 48_271) % 2_147_483_647) / 2_147_483_647, int = (a, b) => a + Math.floor(R() * (b - a + 1)), pick = (a) => a[int(0, a.length - 1)];
  const add = (day, n) => new Date(Date.parse(day) + n * 864e5).toISOString().slice(0, 10), bad = [];
  for (let k = 0; k < 150; k++) {
    const loan = { ...LOAN, startDate: add('2026-01-01', int(0, 180)), principalCents: int(300, 2_500) * 1_000, termMonths: int(4, 18), annualRatePct: int(600, 2_900) / 100, partialMonths: pick(['BY_DAYS', 'WHOLE']), convention: pick(['THIRTY_360', 'ACTUAL_365']),
      paymentFrequency: pick(['MONTHLY', 'MONTHLY', 'SEMI_MONTHLY', 'BI_WEEKLY', 'WEEKLY']) };
    const plan = see(loan, loan.startDate, []).bills, days = (Date.parse(plan.at(-2).dueDate) - Date.parse(loan.startDate)) / 864e5;
    const first = Array.from({ length: int(1, 3) }, () => [add(loan.startDate, int(1, days)), Math.round(plan[0].totalDueCents * pick([0.3, 0.7, 1, 1.4, 2, 3.2]))]).sort((a, b) => (a[0] < b[0] ? -1 : 1));
    const [a, b] = ['RECEIVED', 'DUE_DATE'].map((regularPaymentsCountFrom) => everyBillOnTime({ ...loan, regularPaymentsCountFrom }, pays(...first)));
    const look = add(loan.startDate, int(1, days)), some = b.deposits.filter((d) => d.effectiveDate <= look && (d.id[0] === 'P' || R() < 0.6));
    if (interest(a.end) !== interest(b.end)) bad.push(`loan ${k}: ${interest(b.end)} instead of ${interest(a.end)}`);
    if (see(loan, look, some).summary.payoffQuoteCents > 0 && afterTheList(loan, look, some) !== 0) bad.push(`loan ${k}: the list leaves ${afterTheList(loan, look, some)}`);
  }
  assert.deepEqual(bad, []);
});
