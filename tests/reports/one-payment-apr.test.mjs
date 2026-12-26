// A loan paid back in one payment: the annual percentage rate (TILA, Regulation Z, 12 CFR Part 1026, Appendix J).
// Run:  node --test one-payment-apr.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const cents = usd => Math.round(usd * 100);
const usd = c => (c / 100).toFixed(2);
const tila = loan => tp.evaluateServicingLoan({
  id: 'L', name: 'L', snapshotDate: loan.startDate, billingModel: 'MONTHLY_ON_BALANCE', convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP',
  allocationStrategy: 'FIFO', annualRateBps: 0, termMonths: 1, deposits: [], ...loan,
}).tila;
const apr = loan => tila(loan).annualPercentageRatePct.toFixed(2);
// No interest, one upfront fee: the borrower gets `advanced` on `from` and pays `paid` on `due`.
const flatFee = (advanced, paid, from, due, more) => ({ startDate: from, firstDueDate: due, principalCents: cents(paid), originationFeeCents: cents(paid) - cents(advanced), ...more });

// 1. The examples the regulation prints for these loans, Appendix J (c)(5)
for (const [name, printed, loan] of [
  ['(i) $1,000 for 255 days, $1,080 back', '11.45', flatFee(1000, 1080, '1978-01-03', '1978-09-15')],
  ['(ii) $1,000 for 6 months, $1,044 back', '8.80', flatFee(1000, 1044, '1978-07-15', '1979-01-15')],
  ['(iii) $1,000 for 18 months, $1,135.19 back', '8.76', flatFee(1000, 1135.19, '1978-07-17', '1980-01-17')],
  ['(iv) $1,000 for 2 years, $1,240 back', '11.36', flatFee(1000, 1240, '1978-01-03', '1980-01-03')],
]) test(`Appendix J (c)(5)${name}: ${printed}%`, () => assert.equal(apr(loan), printed));

// 2. A loan at 12% without any fee has an APR of 12%
for (const [months, due, paid] of [[3, '2026-04-15', '1030.00'], [6, '2026-07-15', '1060.00'], [9, '2026-10-15', '1090.00'], [12, '2027-01-15', '1120.00']])
  test(`$1,000 at 12% for ${months} months, no fee: one payment of $${paid}, APR 12.00%`, () => {
    const t = tila({ startDate: '2026-01-15', firstDueDate: due, principalCents: 100000, annualRateBps: 1200, billingModel: 'DAILY_SIMPLE_INTEREST' });
    assert.deepEqual([t.paymentSchedule.length, usd(t.totalOfPaymentsCents)], [1, paid]);
    assert.equal(t.annualPercentageRatePct.toFixed(2), '12.00');
  });

// 3. Two weeks, $15 for every $100: 15% x 365 / 14 = 391.07%
for (const paymentFrequency of ['MONTHLY', 'BI_WEEKLY', 'WEEKLY'])
  test(`$500 for 14 days with a $75 fee, paymentFrequency ${paymentFrequency}: 391.07%`, () => assert.equal(apr(flatFee(500, 575, '2026-01-02', '2026-01-16', { paymentFrequency })), '391.07'));

// 4. Month ends: January 28 to February 28 is one month, and so is January 31 to February 28
for (const from of ['2026-01-28', '2026-01-31'])
  test(`$1,000 from ${from} to 2026-02-28 with a $10 fee: 12.00%`, () => assert.equal(apr(flatFee(1000, 1010, from, '2026-02-28')), '12.00'));
