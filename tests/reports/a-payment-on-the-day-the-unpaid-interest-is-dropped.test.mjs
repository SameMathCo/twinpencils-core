// MONTHLY_ON_BALANCE: a payment on the day of a new agreement that drops the unpaid interest (MODIFY, unpaidInterest: 'FORGIVE').
// Run: node --test a-payment-on-the-day-the-unpaid-interest-is-dropped.test.mjs   (TWINPENCILS_PKG=/path/to/package/index.mjs tests another copy)
import test from 'node:test';
import assert from 'node:assert/strict';
const tp = await import(process.env.TWINPENCILS_PKG ? new URL(process.env.TWINPENCILS_PKG, 'file://').href : '@samemathco/twinpencils-core');
await tp.init();

// $10,000.00 at 12% for 12 months, $888.49 a month. Paid on February 1 and March 1: $8,415.14 principal. April's bill is $84.15 + $804.34.
const B = 88_849, AGREED = '2026-04-20';
const loan = (day, amountCents, more) => ({
  id: 'DAY', name: 'DAY', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel: 'MONTHLY_ON_BALANCE',
  convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO', snapshotDate: AGREED,
  deposits: [['2026-02-01', B], ['2026-03-01', B], [day, amountCents]].map(([effectiveDate, cents], i) => ({ id: `P${i}`, effectiveDate, amountCents: cents })),
  changes: [{ id: 'C', type: 'MODIFY', effectiveDate: AGREED, firstDueDate: '2026-05-01', payments: 10, unpaidInterest: 'FORGIVE', pastDueBills: 'KEEP', ...more }],
});
const at = (l) => tp.evaluateServicingLoan(l).summary;
const both = (l) => [at(l).payoffQuoteCents, at(l).totalForgivenCents];

test("April's bill is paid on the day: $7,610.80 is left, and the $48.20 since April 1 are dropped", () => {
  // 8,415.14 - 804.34 = 7,610.80; 7,610.80 x 12% x 19/360 = 48.20
  assert.deepEqual(both(loan(AGREED, B)), [761_080, 4_820]);
});

test('the same when the bill was paid a day before', () => {
  assert.deepEqual(both(loan('2026-04-19', B)), [761_080, 4_820]);
});

test("no bill is past due after the payment, so pastDueBills makes no difference", () => {
  assert.deepEqual(both(loan(AGREED, B)), both(loan(AGREED, B, { pastDueBills: 'CLEAR' })));
});

test('an agreement that drops interest never makes the payoff higher', () => {
  for (const cents of [1_000, 8_415, 40_000, B - 1, B, B + 1, 100_000, 2 * B, 300_000]) {
    const l = loan(AGREED, cents), without = at({ ...l, changes: [] }).payoffQuoteCents, now = at(l);
    assert.ok(now.payoffQuoteCents <= without, `payment ${cents}: ${without} without the agreement, ${now.payoffQuoteCents} with it`);
  }
});

test("the month-end totals and the certificate agree with the report", () => {
  const l = { ...loan(AGREED, B), snapshotDate: '2026-04-30' }, m = tp.monthEndTotals({ loan: l, from: '2026-04-01', through: '2026-04-30' }).interest;
  assert.equal(m.activity.forgivenCents, at(l).totalForgivenCents);
  assert.equal(tp.certifyServicingLoan(l).status, 'CERTIFIED');
});

test('the new plan is the same as when the bill was paid a day before: $798.53 a month', () => {
  const bills = (l) => tp.evaluateServicingLoan({ ...l, snapshotDate: '2027-03-01' }).bills.filter((b) => b.dueDate > AGREED).map((b) => b.totalDueCents);
  assert.equal(bills(loan(AGREED, B))[0], 79_853);
  assert.deepEqual(bills(loan(AGREED, B)), bills(loan('2026-04-19', B)));
});
