// ACTUAL_ACTUAL_ICMA, paid twice a month: a year of interest costs the yearly rate, not half of it.
// The tests don't say how a month is split between its two halves (by days, or 1/24 each). Both pass.
// Run:  node --test icma-twice-a-month.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = c => (c < 0 ? '-$' : '$') + (Math.abs(c) / 100).toFixed(2);
// $10,000.00 at 12% from January 1, paid back in a year on the 1st and the 15th, 24 payments of $443.21.
const LOAN = {
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1000000, annualRatePct: 12, termMonths: 24, paymentFrequency: 'SEMI_MONTHLY', dueDays: [1, 15],
  billingModel: 'DAILY_SIMPLE_INTEREST', convention: 'ACTUAL_ACTUAL_ICMA', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO', deposits: [],
};
const MODELS = ['DAILY_SIMPLE_INTEREST', 'AMORTIZED', 'MONTHLY_ON_BALANCE'];
const pay = (day, amountCents) => ({ id: day, effectiveDate: day, amountCents });
const on = (loan, day) => ({ ...loan, snapshotDate: day, deposits: loan.deposits.filter(p => p.effectiveDate <= day) });
const see = (loan, day) => tp.evaluateServicingLoan(on(loan, day));
const payoff = (loan, day) => see(loan, day).summary.payoffQuoteCents;
const between = (cents, low, high, what) => assert.ok(cents >= low * 100 && cents <= high * 100, `${what}: ${usd(cents)}, should be ${low === high ? usd(low * 100) : `between ${usd(low * 100)} and ${usd(high * 100)}`}`);

// Every bill is paid on its due date, exactly what it asks.
function paidOnTime(loan) {
  const l = { ...loan, deposits: [] }, interest = [];
  for (const { dueDate } of see(l, l.startDate).bills) {
    const bill = see(l, dueDate).bills.find(b => b.dueDate === dueDate);
    interest.push(bill.scheduledInterestCents);
    if (bill.remainingDueCents > 0) l.deposits.push(pay(dueDate, bill.remainingDueCents));
  }
  return { loan: l, interest, total: interest.reduce((sum, c) => sum + c, 0) };
}
const oneYearOfInterestOnly = { interestOnlyPeriods: 24, termMonths: 48 };
const firstYear = loan => paidOnTime({ ...loan, ...oneYearOfInterestOnly }).interest.slice(0, 24);

for (const billingModel of MODELS) {
  for (const dueDays of [[1, 15], [15, 30], [15, 31], [5, 20], [10, 25], undefined])
    test(`${billingModel}, due on ${dueDays ? `day ${dueDays.join(' and day ')}` : 'the default days'}: a year of interest only is 12% of $10,000.00`, () => {
      // The first due day of the year decides where the year starts, so that it has 24 whole halves.
      const startDate = dueDays ? `2026-01-${String(dueDays[0]).padStart(2, '0')}` : LOAN.startDate;
      const interest = firstYear({ ...LOAN, billingModel, dueDays, startDate });
      between(interest.reduce((sum, c) => sum + c, 0), 1199.88, 1200.12, 'interest of the year'); // 24 roundings
      for (const cents of interest) between(cents, 43, 57, 'half a month');
    });
  test(`${billingModel}: paid back in a year with 24 payments of $443.21`, () => {
    const { total } = paidOnTime({ ...LOAN, billingModel });
    between(total, 634, 637.5, 'interest of the loan'); // THIRTY_360: 635.06. By the formula, 24 equal halves: 636.94
  });
  test(`${billingModel}: payoff on January 8, a week after the start`, () => {
    between(payoff({ ...LOAN, billingModel }, '2026-01-08') - 1000000, 22, 26, 'a week of interest'); // 100.00 x 7 / 31, or 50.00 x 7 / 14
  });
  test(`${billingModel}: nothing is paid, payoff 3 months after the last bill`, () => {
    // 15 months at 1% of $10,000.00. AMORTIZED charges scheduled interest on the scheduled balance until the last bill, then 1% a month.
    const loan = { ...LOAN, billingModel }, extra = payoff(loan, '2027-04-01') - payoff(loan, '2027-01-01');
    between(extra, 299, 301, 'three months of interest');
    if (billingModel !== 'AMORTIZED') between(payoff(loan, '2027-04-01'), 11499.9, 11500.1, 'payoff');
  });
  test(`${billingModel}: the certificate accepts the loan with every payment made`, () => {
    const { loan } = paidOnTime({ ...LOAN, billingModel });
    assert.deepEqual(loan.deposits.filter(p => tp.certifyServicingLoan(on(loan, p.effectiveDate)).status !== 'CERTIFIED').map(p => p.effectiveDate), []);
  });
}

test('a month without a payment costs the same, twice a month or monthly', () => {
  const { dueDays, ...rest } = LOAN;
  for (const day of ['2026-02-01', '2026-03-01', '2026-07-01', '2027-01-01'])
    assert.equal(usd(payoff(LOAN, day)), usd(payoff({ ...rest, paymentFrequency: 'MONTHLY', termMonths: 12 }, day)), day);
});

test('the disclosed APR of a 12% loan without fees is about 12%', () => {
  const { annualPercentageRatePct, financeChargeCents } = see(LOAN, LOAN.startDate).tila;
  assert.ok(annualPercentageRatePct > 11.9 && annualPercentageRatePct < 12.1, `${annualPercentageRatePct}%`);
  between(financeChargeCents, 634, 637.5, 'finance charge');
});

test('every payment rhythm: a year of interest only is 12% of $10,000.00', () => {
  for (const [paymentFrequency, bills] of [['MONTHLY', 12], ['SEMI_MONTHLY', 24], ['BI_WEEKLY', 26], ['WEEKLY', 52]]) {
    const { interest } = paidOnTime({ ...LOAN, dueDays: undefined, paymentFrequency, termMonths: 2 * bills, interestOnlyPeriods: bills });
    between(interest.slice(0, bills).reduce((sum, c) => sum + c, 0), 1200 - bills / 200, 1200 + bills / 200, paymentFrequency); // half a cent for each bill
  }
});

// Handed over on any day: the next system goes on as the loan in one piece.
const handedOver = (loan, day) => {
  const s = see(loan, day).closingSnapshot;
  return { ...loan, startDate: day, opening: s, principalCents: s.principalCents, termMonths: s.paymentsLeft, contractPaymentCents: s.regularPaymentCents, deposits: loan.deposits.filter(p => p.effectiveDate > day) };
};
for (const billingModel of MODELS)
  test(`${billingModel}: handed over on January 8, January 15 or January 20, paid on time`, () => {
    const { loan } = paidOnTime({ ...LOAN, billingModel });
    for (const day of ['2026-01-08', '2026-01-15', '2026-01-20'])
      for (const later of ['2026-02-01', '2026-02-20', '2026-06-15', '2026-12-15'])
        assert.equal(usd(payoff(handedOver(loan, day), later)), usd(payoff(loan, later)), `handed over on ${day}, payoff on ${later}`);
  });
