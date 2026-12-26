// Running list 9: what 0.15.1 left open, one or more tests for each number of the list.
// Run:  node --test running-list-9.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = c => (c < 0 ? '-$' : '$') + (Math.abs(c) / 100).toFixed(2);
// $10,000.00 at 12% from January 1, 12 payments of $888.49. February and March are paid on time: $8,415.14 is left. A month has 30 days.
const LOAN = {
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1000000, annualRatePct: 12, termMonths: 12, contractPaymentCents: 88849,
  convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO',
};
const [DAILY, MONTHLY] = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE'];
const pay = (day, amountCents = 88849, more) => ({ id: `${day} ${amountCents}`, effectiveDate: day, amountCents, ...more });
const paid = [pay('2026-02-01'), pay('2026-03-01')];
const see = (loan, day) => tp.evaluateServicingLoan({ ...loan, snapshotDate: day });
const owed = (loan, day) => usd(see(loan, day).summary.payoffQuoteCents);

// ---- 1. waterfallScope: DAILY and MONTHLY take all overdue interest first, whatever it says ----
for (const billingModel of [DAILY, MONTHLY]) test(`1. ${billingModel}, one bill behind: PER_BILL pays the oldest bill first, interest and principal, or is refused`, () => {
  // February isn't paid. From March to August $888.49 on every 1st.
  const payoff = waterfallScope => owed({ ...LOAN, billingModel, waterfallScope, deposits: ['03', '04', '05', '06', '07', '08'].map(month => pay(`2026-${month}-01`)) }, '2026-08-01');
  assert.equal(payoff('ALL_DUE_BILLS'), '$5254.30'); // 200.00 + 688.49, 93.12 + 795.37, 85.16 + 803.33 ...
  let perBill;
  try { perBill = payoff('PER_BILL'); } catch { return; } // refused is fine
  assert.equal(perBill, '$5250.00'); // 100.00 + 788.49, 100.00 + 788.49, 92.12 + 796.37, 84.23 + 804.26, 76.27 + 812.22, 68.22 + 820.27. July: 60.10
});

// ---- 2. An early-payment window longer than the time between two bills: one payment or two on the same day cost the same ----
test('2. MONTHLY, paid weekly, a window of 14 days: $793.42 on January 2, in one payment or in two', () => {
  const loan = { ...LOAN, billingModel: MONTHLY, paymentFrequency: 'WEEKLY', termMonths: 26, contractPaymentCents: 39671, earlyPaymentWindowDays: 14 };
  const interest = deposits => usd(see({ ...loan, deposits }, '2026-01-02').summary.totalPaidInterestCents);
  assert.equal(interest([pay('2026-01-02', 39671), pay('2026-01-02', 39671, { id: 'second' })]), '$45.29'); // January 8: 23.08. January 15: 22.21 on 9,626.37
  assert.equal(interest([pay('2026-01-02', 79342)]), '$45.29');
});

// ---- 3. A month that is split by days: the parts share the twelfth, so $1.00 extra saves $1.00 and a cent or two of interest ----
for (const convention of ['THIRTY_360', 'THIRTY_360_US', 'ACTUAL_ACTUAL_ICMA', 'ACTUAL_365', 'ACTUAL_ACTUAL', 'ACTUAL_360', 'THIRTY_ACTUAL']) test(`3. MONTHLY, ${convention}: $1.00 extra on February 10 or on March 10, split by days`, () => {
  const loan = { ...LOAN, billingModel: MONTHLY, convention }, extra = day => pay(day, 100, { extraPrincipalRule: 'BY_DAYS' });
  for (const [deposits, day, due] of [[[pay('2026-02-01')], '2026-02-10', '2026-03-01'], [paid, '2026-03-10', '2026-04-01']]) {
    const without = owed({ ...loan, deposits }, due), withIt = owed({ ...loan, deposits: [...deposits, extra(day)] }, due), saved = Math.round((without.slice(1) - withIt.slice(1)) * 100);
    assert.ok(saved >= 100 && saved <= 103, `$1.00 extra on ${day}: ${withIt} is owed on ${due}, without it ${without}`);
  }
});
test('3. MONTHLY, ACTUAL_365: the rate goes from 12% to 12.01% on March 10', () => {
  const loan = { ...LOAN, billingModel: MONTHLY, convention: 'ACTUAL_365', partialMonths: 'BY_DAYS', deposits: paid, rateOverrides: [{ effectiveDate: '2026-03-10', annualRatePct: 12.01 }] };
  const more = see(loan, '2026-04-01').summary.payoffQuoteCents - 849929; // 8,415.14 and a month at 12%: 84.15. With 22 of 31 days at 12.01%: 84.20
  assert.ok(more >= 4 && more <= 6, `0.01% more for 22 days costs ${usd(more)} instead of $0.05`);
});

// ---- 4. Disclosure: payments that differ from the start. Printed answers: Regulation Z, Appendix J (c)(2)(i), (c)(4)(i), and official comment 22(a)(1)-4 (rate steps) ----
// balanceModifications has plannedAtOrigination for this. No interest and an upfront fee, so the payments are exactly the printed ones.
const times = (n, amount) => Array(n).fill(amount);
for (const [example, printed, advanced, regular, payments] of [
  ['Appendix J (c)(2)(i), first payment $250.00, then $230.00', '10.08', 5000, 230, [250, ...times(23, 230)]],
  ['Appendix J (c)(4)(i), first payment $250.00, then $230.00, last $280.00', '10.90', 5000, 230, [250, ...times(22, 230), 280]],
  ['official comment 22(a)(1)-4, $210.71 for two years, $220.25 for two, $222.59 for one', '10.75', 10000, 210.71, [...times(24, 210.71), ...times(24, 220.25), ...times(12, 222.59)]],
]) test(`4. ${example}: ${printed}%`, () => {
  const cents = payments.map(p => Math.round(p * 100)), principalCents = cents.reduce((a, b) => a + b), contractPaymentCents = Math.round(regular * 100);
  const paymentOverrides = cents.map((paymentCents, i) => ({ period: i + 1, paymentCents, plannedAtOrigination: true })).filter(o => o.paymentCents !== contractPaymentCents && o.period < cents.length);
  const { tila } = see({ ...LOAN, billingModel: MONTHLY, startDate: '2026-01-10', firstDueDate: '2026-02-10', annualRatePct: 0, principalCents, originationFeeCents: principalCents - advanced * 100, termMonths: cents.length, contractPaymentCents, paymentOverrides }, '2026-01-10');
  assert.deepEqual(tila.paymentSchedule.map(p => p.paymentAmountCents), cents);
  assert.equal(tila.annualPercentageRatePct.toFixed(2), printed);
});
