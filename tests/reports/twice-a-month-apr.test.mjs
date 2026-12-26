// A loan paid twice a month: the annual percentage rate against the equation that Regulation Z prints for it,
// 12 CFR Part 1026, Appendix J (c)(1): A = P x ä / ((1 + f i)(1 + i)^t). The first payment comes t unit-periods and a fraction f
// after the start, every later one exactly one unit-period (half a month) after the one before it.
// Run:  node --test twice-a-month-apr.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const DAY = 864e5, iso = t => new Date(t).toISOString().slice(0, 10);
const lastDay = d => new Date(Date.UTC(d.getUTCFullYear(), d.getUTCMonth() + 1, 0)).getUTCDate();
const disclose = loan => tp.evaluateServicingLoan({
  id: 'L', name: 'L', snapshotDate: loan.startDate, principalCents: 500000, annualRateBps: 3000, termMonths: 12, paymentFrequency: 'SEMI_MONTHLY', dueDays: [1, 16],
  billingModel: 'DAILY_SIMPLE_INTEREST', convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO', deposits: [], ...loan,
}).tila;
/** The printed equation, solved for the payments in the disclosure. The first one is less than a month after the start here, so (b)(5)(iii) counts its real days. */
const printedEquation = ({ paymentSchedule }, startDate, financed = 5000) => {
  const days = (Date.parse(paymentSchedule[0].paymentDate) - Date.parse(startDate)) / DAY, t = Math.floor(days / 15), f = (days % 15) / 15;
  const worth = i => paymentSchedule.reduce((sum, p, k) => sum + p.paymentAmountCents / 100 / ((1 + f * i) * (1 + i) ** (t + k)), 0);
  let lo = 0, hi = 1;
  for (let k = 0; k < 100; k++) { const mid = (lo + hi) / 2; if (worth(mid) > financed) lo = mid; else hi = mid; }
  return 2400 * lo;
};
const show = x => x.toFixed(2);

// 1. No fee, so the APR is the rate. Month ends of 28, 29, 30 and 31 days lie between the first two payments.
for (const annualRateBps of [1200, 3000])
  for (const [startDate, firstDueDate, monthOf] of [['2027-02-02', '2027-02-16', 28], ['2028-02-02', '2028-02-16', 29], ['2027-04-02', '2027-04-16', 30], ['2027-03-05', '2027-03-16', 31]])
    test(`$5,000 at ${annualRateBps / 100}%, no fee, 12 payments on the 1st and 16th, start ${startDate} (a month of ${monthOf} days): APR ${show(annualRateBps / 100)}%`, () => {
      const r = disclose({ startDate, firstDueDate, annualRateBps });
      assert.equal(show(printedEquation(r, startDate)), show(annualRateBps / 100), 'the equation');
      assert.equal(show(r.annualPercentageRatePct), show(annualRateBps / 100), 'the library');
    });

// 2. With a fee and with an interest-only start
for (const [name, more, financed] of [['a $250 fee', { originationFeeCents: 25000 }, 4750], ['two months of interest only', { interestOnlyPeriods: 4 }]])
  test(`$5,000 at 30%, start 2027-03-05, ${name}: the APR of the equation`, () => {
    const startDate = '2027-03-05', r = disclose({ startDate, firstDueDate: '2027-03-16', ...more });
    assert.equal(show(r.annualPercentageRatePct), show(printedEquation(r, startDate, financed)));
  });

// 3. Every fifth start day of two years
for (const dueDays of [[1, 16], [1, 15], [5, 20], [15, 31]])
  test(`due on day ${dueDays[0]} and ${dueDays[1]}: the APR of the equation for every fifth start day of 2027 and 2028`, () => {
    const wrong = [];
    for (let from = Date.parse('2027-01-01'); from < Date.parse('2029-01-01'); from += 5 * DAY) {
      let due = from + DAY;
      for (; ; due += DAY) { const d = new Date(due); if (dueDays.some(x => Math.min(x, lastDay(d)) === d.getUTCDate())) break; }
      const startDate = iso(from), r = disclose({ startDate, firstDueDate: iso(due), dueDays });
      const got = r.annualPercentageRatePct, want = printedEquation(r, startDate);
      if (Math.abs(got - want) > 0.0005) wrong.push(`${startDate}: ${got.toFixed(4)} instead of ${want.toFixed(4)}`);
    }
    assert.deepEqual(wrong, []);
  });
