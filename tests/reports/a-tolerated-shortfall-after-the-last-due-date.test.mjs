// A payment is a little short, and the lender's tolerance (90% of a bill, or a fixed amount) lets it pass. While the loan runs the borrower isn't late.
// Once the last due date has passed and the loan is past due, the shortfall is past due with the rest (ADR 0012, "Updates in v0.19.0", #241 Q4).
// $10,000.00 at 12% for 12 months from January 1, 2026, THIRTY_360: twelve bills of $888.49, the last one on January 1, 2027.
// All loans made up.  Run:  node --test a-tolerated-shortfall-after-the-last-due-date.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = (c) => `$${(c / 100).toFixed(2)}`;
const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
const PCT = { delinquencyThresholdPctBps: 9_000 }, FIXED = { delinquencyThresholdCents: 5_000 };
/** Eleven payments on their due dates, the one of November 1 `short` cents short; `extra` cents to principal on August 15. Then nothing. */
const LOAN = (billingModel, { short = 3_849, extra = 0, ...more } = {}) => ({ id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel, convention: 'THIRTY_360',
  allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', ...more, deposits: [...Array.from({ length: 11 }, (_, i) => ({ id: `P${i + 1}`, effectiveDate: `2026-${String(i + 2).padStart(2, '0')}-01`, amountCents: i === 9 ? 88_849 - short : 88_849 })),
    ...(extra ? [{ id: 'X', effectiveDate: '2026-08-15', amountCents: extra, applyTo: ['PRINCIPAL'] }] : [])].sort((a, b) => a.effectiveDate.localeCompare(b.effectiveDate)) });
const run = (loan, snapshotDate) => tp.evaluateServicingLoan({ ...loan, snapshotDate });
/** What the bills that were due before `day` still ask for. */
const left = (report, day) => report.bills.filter((b) => b.dueDate < day).reduce((sum, b) => sum + b.remainingDueCents, 0);
const says = (r) => `${usd(r.summary.payoffQuoteCents)} owed, ${usd(r.summary.totalPastDueCents)} past due, ${r.highlights.daysPastDue} days`;
const certified = (loan, snapshotDate) => assert.equal(tp.certifyServicingLoan({ ...loan, snapshotDate }).status, 'CERTIFIED', snapshotDate);

for (const [rule, what] of [['the 90% rule', PCT], ['a tolerance of $50.00', FIXED]]) {
  const cases = [['$50.00 extra to principal in August', { extra: 5_000 }, ['$888.13 owed, $888.13 past due, 45 days', '$887.89 owed, $887.89 past due, 45 days', '$889.69 owed, $889.69 past due, 45 days']],
    ['no extra payment', {}, ['$941.20 owed, $941.20 past due, 45 days', '$941.20 owed, $941.20 past due, 45 days', '$940.43 owed, $926.96 past due, 45 days']], // AMORTIZED: the interest since January 1 is on no bill (#141)
    ['an interest credit of $5.00 on January 10', { interestAdjustments: [{ id: 'A', effectiveDate: '2027-01-10', amountCents: -500 }] }, ['$936.20 owed, $936.20 past due, 45 days', '$936.20 owed, $936.20 past due, 45 days', '$935.43 owed, $926.96 past due, 45 days']]];
  for (const [name, more, want] of cases) for (const [i, model] of MODELS.entries()) test(`${model}, ${rule}, ${name}: on February 15 ${want[i].split(', ')[1]}`, () => {
    const loan = LOAN(model, { ...what, ...more }), r = run(loan, '2027-02-15');
    assert.equal(says(r), want[i]);
    assert.equal(usd(r.summary.totalPastDueCents), usd(left(r, '2027-02-15')), 'all that is left on the bills');
    assert.equal(r.bills.find((b) => b.remainingDueCents === 3_849).daysPastDue, 0, 'the tolerated bill itself stays at 0 days');
    certified(loan, '2027-02-15');
  });
}

test('every two weeks, tolerance $25.00: a bill of $945.71 is missed and the last bill is only $14.90: on September 27 all $1,010.54 is past due', () => {
  const loan = { id: 'L', name: 'L', startDate: '2025-10-27', principalCents: 560_000, annualRatePct: 9.99, termMonths: 6, paymentFrequency: 'BI_WEEKLY', billingModel: 'DAILY_SIMPLE_INTEREST', convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', delinquencyThresholdCents: 2_500,
    deposits: ['2025-11-10', '2025-11-24', '2025-12-08', '2025-12-22', '2026-01-05'].map((effectiveDate, i) => ({ id: `P${i + 1}`, effectiveDate, amountCents: 94_572 })), changes: [{ type: 'TERM', id: 'T', effectiveDate: '2026-01-16', addPayments: 4, payment: 'KEEP' }] };
  const r = run(loan, '2026-09-27');
  assert.equal(says(r), '$1010.54 owed, $1010.54 past due, 251 days'); assert.equal(usd(left(r, '2026-09-27')), '$1010.54'); certified(loan, '2026-09-27');
});

for (const model of MODELS) for (const short of [500, 3_849, 8_800]) for (const [name, what] of [['90% rule', PCT], ['tolerance of $100.00', { delinquencyThresholdCents: 10_000 }]]) {
  test(`${model}, ${name}, ${usd(short)} short: past due is what the bills ask for, with and without extra payments, from January 2 to June 30`, () => {
    for (const extra of [0, 5_000, 30_000]) for (const day of ['2027-01-02', '2027-01-15', '2027-02-15', '2027-06-30']) {
      const r = run(LOAN(model, { short, extra, ...what }), day);
      assert.equal(usd(r.summary.totalPastDueCents), usd(left(r, day)), `${usd(extra)} extra, ${day}`);
    }
  });
}

// These pass on 0.24.0 too and have to stay as they are.
for (const model of MODELS) test(`${model}: before the last due date the shortfall isn't past due, and without a tolerance it always is`, () => {
  assert.match(says(run(LOAN(model, PCT), '2026-12-20')), /, \$0\.00 past due, 0 days$/);
  assert.match(says(run(LOAN(model), '2026-12-20')), /, \$38\.49 past due, 19 days$/);
  const r = run(LOAN(model), '2027-02-15'); assert.equal(usd(r.summary.totalPastDueCents), usd(left(r, '2027-02-15'))); assert.equal(r.highlights.daysPastDue, 76);
});
for (const model of MODELS) test(`${model}: the last bill is paid, and only the tolerated shortfall is left: nothing is past due`, () => {
  const loan = LOAN(model, PCT); loan.deposits.push({ id: 'P12', effectiveDate: '2027-01-01', amountCents: 88_849 });
  assert.match(says(run(loan, '2027-02-15')), /, \$0\.00 past due, 0 days$/);
});
