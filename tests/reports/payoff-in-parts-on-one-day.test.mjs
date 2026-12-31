// Feature: creditUnusedDaysOnPayoff: 'SAME_DAY'. MONTHLY_ON_BALANCE.
// The payoff quoted for a day closes the loan that day, in one payment or in several. What a payment on the payoff day was charged ahead for the days after it is given back
// if the loan is paid off that same day. A month paid ahead on an earlier day is still not given back (that is what `true` does), and the default stays `false`.
// $10,000.00 at 12% from January 1, 2026, 12 payments of $888.49 on the 1st, THIRTY_360, FIFO, ROUND_HALF_UP, extra principal by days. All loans made up.
// Run:  node --test payoff-in-parts-on-one-day.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const PLAIN = { id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel: 'MONTHLY_ON_BALANCE',
  convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP' };
const LOAN = { ...PLAIN, partialMonths: { extraPrincipal: 'BY_DAYS' }, creditUnusedDaysOnPayoff: 'SAME_DAY' };
const upTo = (day, deposits) => deposits.filter((d) => d.effectiveDate <= day);
const see = (loan, snapshotDate, deposits) => tp.evaluateServicingLoan({ ...loan, snapshotDate, deposits: upTo(snapshotDate, deposits) });
const quote = (loan, day, deposits = []) => see(loan, day, deposits).summary.payoffQuoteCents;
const status = (loan, snapshotDate, deposits) => tp.certifyServicingLoan({ ...loan, snapshotDate, deposits: upTo(snapshotDate, deposits) }).status;
const add = (day, n) => new Date(Date.parse(day) + n * 864e5).toISOString().slice(0, 10);
const on = (day, ...amounts) => amounts.map((amountCents, i) => ({ id: `N${i + 1}`, effectiveDate: day, amountCents }));
// what is still owed (left over: below zero) after these amounts are paid on `day`
function after(loan, day, deposits, ...amounts) {
  const { summary } = see(loan, day, [...deposits, ...on(day, ...amounts)]);
  return summary.payoffQuoteCents - summary.unallocatedOverpaymentCents;
}
const DAYS = { 'January 10': ['2026-01-10', 1_003_000], 'January 20': ['2026-01-20', 1_006_333], 'February 11, February bill missed': ['2026-02-11', 1_013_333], 'February 20, February bill missed': ['2026-02-20', 1_016_333] };

test('two halves of the payoff on one day cost what one payment costs (fails on 0.25.0: the option is new)', () => {
  for (const [name, [day, payoff]] of Object.entries(DAYS)) {
    const half = Math.floor(payoff / 2);
    assert.equal(quote(LOAN, day), payoff, name);
    assert.equal(after(LOAN, day, [], half), payoff - half, `${name}: the payoff after the first half`);
    assert.equal(after(LOAN, day, [], half, payoff - half), 0, `${name}: after both halves`);
    for (const paid of [on(day, half), on(day, half, payoff - half)]) assert.equal(status(LOAN, day, paid), 'CERTIFIED', name);
  }
});

test('a month paid ahead on an earlier day is not given back (fails on 0.25.0: the option is new)', () => {
  const paid = [{ id: 'P1', effectiveDate: '2026-01-20', amountCents: 88_849 }]; // $100.00 for all of January, $788.49 of principal
  assert.equal(quote(LOAN, '2026-01-22', paid), 921_151);
  assert.equal(quote({ ...LOAN, creditUnusedDaysOnPayoff: false }, '2026-01-22', paid), 921_151);
  assert.equal(quote(LOAN, '2026-01-20', paid), 921_151 - 3_667); // on the day itself January has cost 19 of its 30 days
});

test('half paid on January 20 and no more: from January 21 on it is an early payment like any other (fails on 0.25.0: the option is new)', () => {
  const paid = on('2026-01-20', 503_166);
  assert.equal(quote(LOAN, '2026-01-20', paid), 503_167);
  for (const day of ['2026-01-21', '2026-01-31', '2026-02-01', '2026-02-20']) assert.equal(quote(LOAN, day, paid), quote({ ...LOAN, creditUnusedDaysOnPayoff: false }, day, paid), day);
  assert.equal(quote(LOAN, '2026-01-21', paid), 1_000_000 + 10_000 - 503_166);
});

test('moved to a new system between the two halves: the rest still closes the loan that day, and not cheaper the day after (fails on 0.25.0: the option is new)', () => {
  const opening = see(LOAN, '2026-01-20', on('2026-01-20', 503_166)).closingSnapshot;
  const moved = { ...LOAN, principalCents: opening.principalCents, termMonths: opening.paymentsLeft, contractPaymentCents: opening.regularPaymentCents, opening };
  assert.equal(quote(moved, '2026-01-20'), 503_167);
  assert.equal(after(moved, '2026-01-20', [], 503_167), 0);
  assert.equal(quote(moved, '2026-01-21'), 506_834);
});

test('the other two billing models do this already, and the default does not change (passes on 0.25.0, and must keep passing)', () => {
  for (const billingModel of ['AMORTIZED', 'DAILY_SIMPLE_INTEREST']) for (const [name, [day]] of Object.entries(DAYS)) {
    const loan = { ...PLAIN, billingModel }, payoff = quote(loan, day), half = Math.floor(payoff / 2);
    assert.equal(after(loan, day, [], half, payoff - half), 0, `${billingModel}, ${name}`);
  }
  const { creditUnusedDaysOnPayoff, ...without } = LOAN;
  assert.equal(after(without, '2026-01-20', [], 503_166, 503_167), 3_667);
});

test('300 made-up loans, the payoff in one, two or three payments on one day, and one cent short (fails on 0.25.0: the option is new)', () => {
  let s = 32_452_843; const bad = [];
  const R = () => (s = (s * 48_271) % 2_147_483_647) / 2_147_483_647, int = (a, b) => a + Math.floor(R() * (b - a + 1)), pick = (a) => a[int(0, a.length - 1)];
  for (let k = 0; k < 300; k++) {
    // weekly and two-weekly loans by actual days: at the end of February THIRTY_360 counts up to 16 days in a period of 14, and that is another question
    const paymentFrequency = pick(['MONTHLY', 'MONTHLY', 'SEMI_MONTHLY', 'BI_WEEKLY', 'WEEKLY']), convention = /WEEKLY/.test(paymentFrequency) ? 'ACTUAL_365' : pick(['THIRTY_360', 'ACTUAL_365', 'ACTUAL_360']);
    const loan = { ...LOAN, startDate: add('2026-01-01', int(0, 360)), principalCents: int(200, 3_000) * 1_000, termMonths: int(8, 36), annualRatePct: int(500, 2_900) / 100, convention, paymentFrequency,
      partialMonths: pick(['BY_DAYS', { extraPrincipal: 'BY_DAYS' }]), regularPaymentsCountFrom: pick(['RECEIVED', 'DUE_DATE']), creditUnusedDaysOnPayoff: pick(['SAME_DAY', 'SAME_DAY', true]) };
    const bills = see(loan, loan.startDate, []).bills, inside = { MONTHLY: 14, SEMI_MONTHLY: 6, BI_WEEKLY: 6, WEEKLY: 2 }[paymentFrequency], paid = [];
    for (let i = 0, n = int(0, 6); i < n; i++) if (R() < 0.88) paid.push({ id: `B${i}`, effectiveDate: add(bills[i].dueDate, pick([0, -int(1, inside), -int(1, inside), int(1, 20)])), amountCents: bills[i].totalDueCents + (R() < 0.2 ? int(1, 60) * 1_000 : 0) });
    paid.sort((a, b) => (a.effectiveDate < b.effectiveDate ? -1 : a.effectiveDate > b.effectiveDate ? 1 : 0));
    const day = add(paid.at(-1)?.effectiveDate ?? loan.startDate, int(0, inside)), payoff = quote(loan, day, paid), one = Math.floor(payoff * int(5, 60) / 100), two = Math.floor(payoff * int(5, 35) / 100);
    if (payoff < 500) continue;
    const owed = { 'one payment': after(loan, day, paid, payoff), 'two payments': after(loan, day, paid, one, payoff - one), 'three payments': after(loan, day, paid, one, two, payoff - one - two),
      'the payoff after a part': after(loan, day, paid, one) - (payoff - one), 'one cent short': after(loan, day, paid, payoff - 1) - 1 };
    for (const [what, cents] of Object.entries(owed)) if (cents !== 0) bad.push(`loan ${k}, ${loan.creditUnusedDaysOnPayoff}: ${what}, ${cents} cents off`);
  }
  assert.deepEqual(bad, []);
});
