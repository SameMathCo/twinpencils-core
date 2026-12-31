// MONTHLY_ON_BALANCE: the last bill, paid in two or more parts inside the early payment window. The first part is an early regular payment and is charged the whole last month.
// A second part before the due date must not charge days of that month again. Same with every partialMonths and regularPaymentsCountFrom.
// $10,000.00 at 12% from January 1, 2026, 3 payments, THIRTY_360, FIFO, ROUND_HALF_UP: bills of $3,400.22 on February 1 and March 1, $3,400.23 on April 1. All loans made up.
// Run:  node --test last-bill-paid-early-in-parts.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const LOAN = { id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 3, billingModel: 'MONTHLY_ON_BALANCE', convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP' };
const upTo = (day, deposits) => deposits.filter((d) => d.effectiveDate <= day);
const see = (loan, snapshotDate, deposits) => tp.evaluateServicingLoan({ ...loan, snapshotDate, deposits: upTo(snapshotDate, deposits) });
const owed = (loan, day, deposits) => { const { summary } = see(loan, day, deposits); return summary.payoffQuoteCents - summary.unallocatedOverpaymentCents; };
const whyNot = (loan, snapshotDate, deposits) => tp.certifyServicingLoan({ ...loan, snapshotDate, deposits: upTo(snapshotDate, deposits) }).invariants.filter((x) => !x.passed).map((x) => x.detail).join(' ');
const add = (day, n) => new Date(Date.parse(day) + n * 864e5).toISOString().slice(0, 10);
const OPTIONS = ['WHOLE', 'BY_DAYS'].flatMap((partialMonths) => ['RECEIVED', 'DUE_DATE'].map((regularPaymentsCountFrom) => ({ partialMonths, regularPaymentsCountFrom })));

// every bill but the last is paid on its due date, then the given parts of the last one
function paidUpToTheLast(loan, ...parts) {
  const bills = see(loan, loan.startDate, []).bills, before = bills.slice(0, -1).map((b) => ({ id: `B${b.billNo}`, effectiveDate: b.dueDate, amountCents: b.totalDueCents }));
  return { last: bills.at(-1), deposits: [...before, ...parts.map(([effectiveDate, amountCents], i) => ({ id: `P${i + 1}`, effectiveDate, amountCents }))] };
}
const SPLITS = {
  '$2,000.00 on March 20': [['2026-03-20', 200_000]],
  '$1,000.00 twice on March 20': [['2026-03-20', 100_000], ['2026-03-20', 100_000]],
  '$1,000.00 on March 20 and March 25': [['2026-03-20', 100_000], ['2026-03-25', 100_000]],
  '$1,000.00, $500.00 and $500.00 on March 20, 22 and 25': [['2026-03-20', 100_000], ['2026-03-22', 50_000], ['2026-03-25', 50_000]],
  '$1,000.00 on March 20 and on April 1': [['2026-03-20', 100_000], ['2026-04-01', 100_000]],
};

test('$2,000.00 of the last bill of $3,400.23, in one, two or three parts: $1,400.23 is owed on April 1 (fails on 0.25.0)', () => {
  // the bill is March's interest, 1% of $3,366.56 = $33.67, and $3,366.56 of principal; $2,000.00 of it is paid
  for (const option of OPTIONS) for (const [name, parts] of Object.entries(SPLITS)) {
    const loan = { ...LOAN, ...option };
    assert.equal(owed(loan, '2026-04-01', paidUpToTheLast(loan, ...parts).deposits), 340_023 - 200_000, `${name}, ${JSON.stringify(option)}`);
  }
});

test('the same payments, looked at on every day from March 20 to April 10: certified (fails on 0.25.0)', () => {
  const refused = [];
  for (const option of OPTIONS) for (const [name, parts] of Object.entries(SPLITS)) for (let day = '2026-03-20'; day <= '2026-04-10'; day = add(day, 1)) {
    const loan = { ...LOAN, ...option };
    if (whyNot(loan, day, paidUpToTheLast(loan, ...parts).deposits)) refused.push(`${day}: ${name}, ${option.partialMonths}, ${option.regularPaymentsCountFrom}`);
  }
  assert.deepEqual(refused, []);
});

test('after the last due date interest runs by days from the last payment on (passes on 0.25.0, and must keep passing)', () => {
  // $1,400.23 is open on April 1. 10 days: $4.67. $400.00 is paid on April 11, $395.33 of it principal: 5 days on $1,004.90 are $1.67
  const { deposits } = paidUpToTheLast(LOAN, ['2026-03-20', 200_000], ['2026-04-11', 40_000]);
  assert.equal(owed(LOAN, '2026-04-10', deposits), 140_023 + 420);
  assert.equal(owed(LOAN, '2026-04-11', deposits), 140_023 + 467 - 40_000);
  assert.equal(owed(LOAN, '2026-04-16', deposits), 100_490 + 167);
  for (const day of ['2026-04-10', '2026-04-11', '2026-04-16']) assert.equal(whyNot(LOAN, day, deposits), '');
});

test('200 made-up loans, the last bill paid early in two parts: the rest of the bill is owed on the due date (fails on 0.25.0)', () => {
  let s = 15_485; const bad = [];
  const R = () => (s = (s * 48_271) % 2_147_483_647) / 2_147_483_647, int = (a, b) => a + Math.floor(R() * (b - a + 1)), pick = (a) => a[int(0, a.length - 1)];
  for (let k = 0; k < 200; k++) {
    const loan = { ...LOAN, ...pick(OPTIONS), startDate: add('2026-01-01', int(0, 360)), principalCents: int(200, 3_000) * 1_000, termMonths: int(3, 9), annualRatePct: int(500, 2_900) / 100,
      convention: pick(['THIRTY_360', 'ACTUAL_365']), paymentFrequency: pick(['MONTHLY', 'MONTHLY', 'SEMI_MONTHLY', 'BI_WEEKLY', 'WEEKLY']) };
    const inside = { MONTHLY: 14, SEMI_MONTHLY: 6, BI_WEEKLY: 6, WEEKLY: 2 }[loan.paymentFrequency], { last } = paidUpToTheLast(loan), first = int(1, inside), second = int(0, first);
    const a = Math.floor(last.totalDueCents * int(10, 60) / 100), b = Math.floor(last.totalDueCents * int(5, 35) / 100);
    const inTwo = paidUpToTheLast(loan, [add(last.dueDate, -first), a], [add(last.dueDate, -second), b]).deposits, inOne = paidUpToTheLast(loan, [add(last.dueDate, -first), a + b]).deposits;
    const later = add(last.dueDate, int(1, 40));
    if (owed(loan, last.dueDate, inTwo) !== last.totalDueCents - a - b) bad.push(`loan ${k}: ${owed(loan, last.dueDate, inTwo)} instead of ${last.totalDueCents - a - b}`);
    if (owed(loan, later, inTwo) !== owed(loan, later, inOne)) bad.push(`loan ${k}, ${later}: ${owed(loan, later, inTwo)} in two parts, ${owed(loan, later, inOne)} in one`);
    for (const day of [add(last.dueDate, -second), last.dueDate, later]) if (whyNot(loan, day, inTwo)) bad.push(`loan ${k}, ${day}: not certified`);
  }
  assert.deepEqual(bad, []);
});
