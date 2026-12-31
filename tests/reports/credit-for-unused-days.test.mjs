// MONTHLY_ON_BALANCE with creditUnusedDaysOnPayoff: true. A bill paid early is charged its whole month. If the loan is paid off before that month is over, the borrower
// gets back what was charged for the days after the payoff day: the interest charged ahead, less what the days up to the payoff cost on the same balance.
// So the credit doesn't depend on how the payoff is paid: one cent short leaves one cent, and two parts on one day cost what one payment costs.
// $10,000.00 at 12% from January 1, 2026, 12 payments of $888.49, THIRTY_360, FIFO, ROUND_HALF_UP, unless a test says otherwise. All loans made up.
// Run:  node --test credit-for-unused-days.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const LOAN = { id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel: 'MONTHLY_ON_BALANCE', creditUnusedDaysOnPayoff: true,
  convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP' };
const pays = (...list) => list.map(([effectiveDate, amountCents], i) => ({ id: `P${i + 1}`, effectiveDate, amountCents }));
const upTo = (day, deposits) => deposits.filter((d) => d.effectiveDate <= day);
const see = (loan, snapshotDate, deposits) => tp.evaluateServicingLoan({ ...loan, snapshotDate, deposits: upTo(snapshotDate, deposits) });
const quote = (loan, day, deposits) => see(loan, day, deposits).summary.payoffQuoteCents;
const status = (loan, snapshotDate, deposits) => tp.certifyServicingLoan({ ...loan, snapshotDate, deposits: upTo(snapshotDate, deposits) }).status;
const add = (day, n) => new Date(Date.parse(day) + n * 864e5).toISOString().slice(0, 10);
// what is still owed (left over: below zero) after these amounts are paid on `day`
function after(loan, day, deposits, ...amounts) {
  const { summary } = see(loan, day, [...deposits, ...amounts.map((amountCents, i) => ({ id: `N${i}`, effectiveDate: day, amountCents }))]);
  return summary.payoffQuoteCents - summary.unallocatedOverpaymentCents;
}

test('February bill paid on January 20, paid off on January 22: January costs 21 days, $70.00 of the $100.00 (fails on 0.25.0)', () => {
  const paid = pays(['2026-01-20', 88_849]); // $100.00 of interest for all of January, $788.49 of principal: $9,211.51 is left
  for (const [day, days, credit] of [['2026-01-22', 21, 3_000], ['2026-01-20', 19, 3_667]]) {
    const { summary } = see(LOAN, day, paid);
    assert.equal(summary.unusedInterestCreditCents, credit, `${day}: $100.00 less ${days} days on $10,000.00`);
    assert.equal(summary.payoffQuoteCents, 921_151 - credit);
    assert.equal(status(LOAN, day, paid), 'CERTIFIED');
  }
});

test('one cent, $1.00, $100.00 or $4,550.00 short of the payoff leaves exactly that much (fails on 0.25.0)', () => {
  const paid = pays(['2026-01-20', 88_849]);
  for (const day of ['2026-01-20', '2026-01-22']) for (const short of [0, 1, 100, 10_000, 455_000]) {
    const payoff = quote(LOAN, day, paid);
    assert.equal(after(LOAN, day, paid, payoff - short), short, `${day}, short by ${short}`);
    if (short > 0) assert.equal(after(LOAN, day, paid, payoff - short, short), 0, `${day}, the missing ${short} paid too`);
  }
});

test("the example of #74: $92.12 charged for February, 24 days are $73.69, so the credit is $18.43 (fails on 0.25.0, where it is $16.83)", () => {
  const paid = pays(['2026-02-01', 88_849], ['2026-02-20', 88_849]), { summary } = see(LOAN, '2026-02-25', paid);
  assert.equal(summary.unusedInterestCreditCents, 9_212 - 7_369);
  assert.equal(summary.payoffQuoteCents, 841_514 - 1_843);
  assert.equal(tp.generatePayoffSchedule({ ...LOAN, snapshotDate: '2026-02-25', deposits: paid }, '2026-02-25', '2026-02-26').days[0].payoffQuoteCents, 839_671);
  assert.equal(after(LOAN, '2026-02-25', paid, 839_671), 0);
});

test("regularPaymentsCountFrom: 'DUE_DATE': the quoted payoff, paid in one payment, closes the loan (fails on 0.25.0)", () => {
  // February 15 leaves $9,211.51: $92.12 for the month to March 15, 17 days to March 2 are $52.20. $9,003.63 of principal less $39.92
  const a = { ...LOAN, startDate: '2026-01-15', partialMonths: 'BY_DAYS', regularPaymentsCountFrom: 'DUE_DATE' }, paidA = pays(['2026-02-28', 118_849]);
  assert.equal(quote(a, '2026-03-02', paidA), 900_363 - (9_212 - 5_220));
  assert.equal(after(a, '2026-03-02', paidA, quote(a, '2026-03-02', paidA)), 0);
  const b = { ...LOAN, regularPaymentsCountFrom: 'DUE_DATE' }, paidB = pays(['2026-01-24', 88_849], ['2026-03-20', 158_849]);
  assert.equal(after(b, '2026-03-31', paidB, quote(b, '2026-03-31', paidB)), 0);
});

test('moved to a new system on January 21: the payoff on January 22 is the same (fails on 0.25.0)', () => {
  const paid = pays(['2026-01-20', 88_849]), opening = see(LOAN, '2026-01-21', paid).closingSnapshot;
  const moved = { ...LOAN, principalCents: opening.principalCents, termMonths: opening.paymentsLeft, contractPaymentCents: opening.regularPaymentCents, opening };
  assert.equal(quote(moved, '2026-01-22', []), 918_151);
  assert.equal(after(moved, '2026-01-22', [], 918_151 - 1), 1);
  assert.equal(status(moved, '2026-01-22', []), 'CERTIFIED');
});

test('without the option a month paid ahead is not given back (passes on 0.25.0, and must keep passing)', () => {
  const loan = { ...LOAN, creditUnusedDaysOnPayoff: false }, paid = pays(['2026-01-20', 88_849]);
  assert.equal(quote(loan, '2026-01-22', paid), 921_151);
  assert.equal(after(loan, '2026-01-22', paid, 921_150), 1);
});

test('200 made-up loans: the payoff closes the loan, in one payment or in two, and one cent short leaves one cent (fails on 0.25.0)', () => {
  let s = 27_644_437; const bad = [];
  const R = () => (s = (s * 48_271) % 2_147_483_647) / 2_147_483_647, int = (a, b) => a + Math.floor(R() * (b - a + 1)), pick = (a) => a[int(0, a.length - 1)];
  for (let k = 0; k < 200; k++) {
    // weekly and two-weekly loans by actual days: at the end of February THIRTY_360 counts up to 16 days in a period of 14, and that is another question
    const paymentFrequency = pick(['MONTHLY', 'MONTHLY', 'SEMI_MONTHLY', 'BI_WEEKLY', 'WEEKLY']), convention = /WEEKLY/.test(paymentFrequency) ? 'ACTUAL_365' : pick(['THIRTY_360', 'ACTUAL_365', 'ACTUAL_360']);
    const loan = { ...LOAN, startDate: add('2026-01-01', int(0, 360)), principalCents: int(200, 3_000) * 1_000, termMonths: int(8, 36), annualRatePct: int(500, 2_900) / 100, convention, paymentFrequency, partialMonths: pick(['BY_DAYS', { periodLength: 'WHOLE', extraPrincipal: 'BY_DAYS' }]), regularPaymentsCountFrom: pick(['RECEIVED', 'DUE_DATE']) };
    const bills = see(loan, loan.startDate, []).bills, inside = { MONTHLY: 14, SEMI_MONTHLY: 6, BI_WEEKLY: 6, WEEKLY: 2 }[loan.paymentFrequency], paid = [];
    for (let i = 0, n = int(1, 6); i < n; i++) if (R() < 0.88) paid.push({ id: `B${i}`, effectiveDate: add(bills[i].dueDate, pick([0, -int(1, inside), -int(1, inside), int(1, 20)])), amountCents: bills[i].totalDueCents + (R() < 0.2 ? int(1, 60) * 1_000 : 0) });
    paid.sort((a, b) => (a.effectiveDate < b.effectiveDate ? -1 : a.effectiveDate > b.effectiveDate ? 1 : 0));
    const day = add(paid.at(-1)?.effectiveDate ?? loan.startDate, int(0, inside)), payoff = quote(loan, day, paid), half = Math.floor(payoff * int(5, 95) / 100);
    if (payoff < 500) continue;
    if (after(loan, day, paid, payoff) !== 0) bad.push(`loan ${k}: one payment leaves ${after(loan, day, paid, payoff)}`);
    if (after(loan, day, paid, half) !== payoff - half) bad.push(`loan ${k}: after ${half} of ${payoff} the payoff is ${after(loan, day, paid, half)}`);
    if (after(loan, day, paid, half, payoff - half) !== 0) bad.push(`loan ${k}: two payments leave ${after(loan, day, paid, half, payoff - half)}`);
    if (after(loan, day, paid, payoff - 1) !== 1) bad.push(`loan ${k}: one cent short leaves ${after(loan, day, paid, payoff - 1)}`);
  }
  assert.deepEqual(bad, []);
});
