// Every rule in docs/STANDARDS.md that can be tested. A test's name starts with the number of its rule.
// First the examples a regulator, a statute or a standards body printed, with the answer they printed. At the end, rules that have no printed example, worked by hand.
// Run:  node --test published-examples.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const cents = usd => Math.round(usd * 100);
const usd = c => (c / 100).toFixed(2);
const times = (n, amount) => Array(n).fill(amount);
const days = (start, end, convention) => tp.calculatePayoffQuote(1000000, 1200, start, end, convention, 'ROUND_HALF_UP').accrualDays;
const interest = (principal, ratePct, start, end, convention) => usd(tp.calculatePayoffQuote(cents(principal), Math.round(ratePct * 100), start, end, convention, 'ROUND_HALF_UP').accruedInterestCents);
const report = loan => tp.evaluateServicingLoan({ id: 'L', name: 'L', snapshotDate: loan.startDate, billingModel: 'MONTHLY_ON_BALANCE', convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO', deposits: [], ...loan });

// --- Annual percentage rate: Regulation Z, 12 CFR Part 1026, Appendix J (b)(9) and (c).
// The loan has no interest and an upfront fee, so its payments are exactly the printed ones: principal = all payments, fee = principal - amount advanced.
const apr = ({ advanced, payments, from, first, more }) => {
  const principalCents = payments.reduce((sum, p) => sum + cents(p), 0);
  const { tila } = report({ startDate: from, firstDueDate: first, principalCents, originationFeeCents: principalCents - cents(advanced), annualRateBps: 0, termMonths: payments.length, contractPaymentCents: cents(payments[0]), ...more });
  assert.deepEqual(tila.paymentSchedule.map(p => p.paymentAmountCents), payments.map(cents), 'the payments are not the printed ones');
  return tila.annualPercentageRatePct.toFixed(2);
};
for (const [example, printed, loan] of [
  ['(b)(9) 36 months', '12.83', { advanced: 1000, payments: times(36, 33.61), from: '1978-01-10', first: '1978-02-10' }],
  ['(c)(1)(i) 24 months', '9.69', { advanced: 5000, payments: times(24, 230), from: '1978-01-10', first: '1978-02-10' }],
  ['(c)(1)(ii) long first period', '11.82', { advanced: 6000, payments: times(36, 200), from: '1978-02-10', first: '1978-04-01' }],
  ['(c)(1)(iii) twice a month, short first period', '10.34', { advanced: 5000, payments: times(24, 219.17), from: '1978-02-23', first: '1978-03-01', more: { paymentFrequency: 'SEMI_MONTHLY', dueDays: [1, 16] } }],
  ['(c)(1)(v) weekly, long first period', '14.96', { advanced: 500, payments: times(30, 17.6), from: '1978-03-20', first: '1978-04-21', more: { paymentFrequency: 'WEEKLY' } }],
  ['(c)(3)(i) larger last payment', '10.50', { advanced: 5000, payments: [...times(23, 230), 280], from: '1978-01-10', first: '1978-02-10' }],
  ['(c)(3)(ii) every two weeks, larger last payment', '12.22', { advanced: 200, payments: [...times(19, 9.5), 30], from: '1978-04-03', first: '1978-04-11', more: { paymentFrequency: 'BI_WEEKLY' } }],
  ['(c)(5)(i) one payment after 255 days', '11.45', { advanced: 1000, payments: [1080], from: '1978-01-03', first: '1978-09-15' }],
  ['(c)(5)(ii) one payment after 6 months', '8.80', { advanced: 1000, payments: [1044], from: '1978-07-15', first: '1979-01-15' }],
  ['(c)(5)(iii) one payment after 18 months', '8.76', { advanced: 1000, payments: [1135.19], from: '1978-07-17', first: '1980-01-17' }],
  ['(c)(5)(iv) one payment after 2 years', '11.36', { advanced: 1000, payments: [1240], from: '1978-01-03', first: '1980-01-03' }],
]) test(`A-1 Appendix J ${example}: ${printed}%`, () => assert.equal(apr(loan), printed));

// Planned-payment Appendix J examples via paymentOverrides[].plannedAtOrigination (#211)
test('A-1 Appendix J (c)(2)(i) irregular first payment: 10.08%', () => {
  const payments = [250, ...times(23, 230)];
  assert.equal(apr({
    advanced: 5000,
    payments,
    from: '1978-01-10',
    first: '1978-02-10',
    more: { contractPaymentCents: 23000, paymentOverrides: [{ period: 1, paymentCents: 25000, plannedAtOrigination: true }] },
  }), '10.08');
});
test('A-1 Appendix J (c)(4)(i) irregular first and last payment: 10.90%', () => {
  const payments = [250, ...times(22, 230), 280];
  assert.equal(apr({
    advanced: 5000,
    payments,
    from: '1978-01-10',
    first: '1978-02-10',
    more: { contractPaymentCents: 23000, paymentOverrides: [{ period: 1, paymentCents: 25000, plannedAtOrigination: true }] },
  }), '10.90');
});
test('A-1 Appendix J (c)(6)(iii) graduated-payment mortgage, 360 payments changing every year: 9.80%', () => {
  const byYear = [291.81, 300.18, 308.78, 317.61, 326.65, 335.92, 345.42, 355.15, 365.12, 375.33, 385.76, 385.42, 385.03, 384.62, 384.17, 383.67, 383.13, 382.54, 381.9, 381.2, 380.43, 379.6, 378.68, 377.69, 376.6, 375.42, 374.13, 372.72, 371.18, 369.5];
  const payments = byYear.flatMap(amt => times(12, amt));
  const paymentOverrides = byYear.flatMap((amt, yr) => Array.from({ length: 12 }, (_, m) => ({ period: yr * 12 + m + 1, paymentCents: cents(amt), plannedAtOrigination: true })));
  assert.equal(apr({
    advanced: 39688.56,
    payments,
    from: '1978-04-10',
    first: '1978-06-01',
    more: { contractPaymentCents: cents(291.81), paymentOverrides },
  }), '9.80');
});
test('A-1 Appendix J (c)(1) twice a month across 28/29/30/31-day month ends and $250 fee (#213)', () => {
  for (const [startDate, firstDueDate] of [['2027-02-02', '2027-02-16'], ['2028-02-02', '2028-02-16'], ['2027-04-02', '2027-04-16'], ['2027-03-05', '2027-03-16']]) {
    const { tila } = report({ startDate, firstDueDate, principalCents: 500000, annualRateBps: 3000, termMonths: 12, paymentFrequency: 'SEMI_MONTHLY', dueDays: [1, 16], billingModel: 'DAILY_SIMPLE_INTEREST' });
    assert.equal(tila.annualPercentageRatePct.toFixed(2), '30.00', startDate);
  }
  const { tila } = report({ startDate: '2027-03-05', firstDueDate: '2027-03-16', principalCents: 500000, originationFeeCents: 25000, annualRateBps: 3000, termMonths: 12, paymentFrequency: 'SEMI_MONTHLY', dueDays: [1, 16], billingModel: 'DAILY_SIMPLE_INTEREST' });
  assert.equal(tila.annualPercentageRatePct.toFixed(2), '50.73');
});

test('A-1 Appendix J (c)(7)(i) three advances of $20,000, 240 payments of $612.36: 10.25%', () => {
  const all = 240 * 61236, advance = 2000000;
  const { tila } = report({
    startDate: '1979-04-10', firstDueDate: '1979-12-10', principalCents: all - 2 * advance, originationFeeCents: all - 3 * advance, annualRateBps: 0, termMonths: 240, contractPaymentCents: 61236,
    balanceModifications: ['1979-06-12', '1979-09-18'].map(effectiveDate => ({ id: effectiveDate, effectiveDate, amountCents: advance, plannedAtOrigination: true })),
  });
  assert.equal(tila.amountFinancedCents, 3 * advance);
  assert.equal(tila.annualPercentageRatePct.toFixed(2), '10.25');
});
test('A-3 Official comment 22(a)(1)-4: 10% for two years, 12% for two years, 14% for one: 10.75%', () => {
  const { tila } = report({
    startDate: '2026-01-01', firstDueDate: '2026-02-01', principalCents: 1000000, annualRateBps: 1000, termMonths: 60,
    rateOverrides: [
      { effectiveDate: '2028-01-01', annualRateBps: 1200, plannedAtOrigination: true },
      { effectiveDate: '2030-01-01', annualRateBps: 1400, plannedAtOrigination: true },
    ],
  });
  assert.equal(tila.annualPercentageRatePct.toFixed(2), '10.75');
});

// --- Day counts. ISDA's workbook of 30/360 examples: start, end, and the days for 30/360 Bond Basis (2006 Definitions 4.16(f)), 30E/360 (4.16(g)) and actual.
const ISDA = `2007-01-15 2007-01-30 15 15 15|2007-01-15 2007-02-15 30 30 31|2007-01-15 2007-07-15 180 180 181|2007-09-30 2008-03-31 180 180 183|2007-09-30 2007-10-31 30 30 31|2007-09-30 2008-09-30 360 360 366|2007-01-15 2007-01-31 16 15 16|2007-01-31 2007-02-28 28 28 28|2007-02-28 2007-03-31 33 32 31|2006-08-31 2007-02-28 178 178 181|2007-02-28 2007-08-31 183 182 184|2007-02-14 2007-02-28 14 14 14|2007-02-26 2008-02-29 363 363 368|2008-02-29 2009-02-28 359 359 365|2008-02-29 2008-03-30 31 31 30|2008-02-29 2008-03-31 32 31 31|2007-02-28 2007-03-05 7 7 5|2007-10-31 2007-11-28 28 28 28|2007-08-31 2008-02-29 179 179 182|2008-02-29 2008-08-31 182 181 184|2008-08-31 2009-02-28 178 178 181|2009-02-28 2009-08-31 183 182 184`
  .split('|').map(row => row.split(' '));
test('D-1 ISDA workbook: THIRTY_360 is 30E/360, 22 of 22', () => { for (const [a, b, , e] of ISDA) assert.equal(days(a, b, 'THIRTY_360'), +e, `${a} to ${b}`); });
test('D-1 ISDA workbook: ACTUAL_365 counts the actual days, 22 of 22', () => { for (const [a, b, , , n] of ISDA) assert.equal(days(a, b, 'ACTUAL_365'), +n, `${a} to ${b}`); });
test('D-1 ISDA workbook: THIRTY_360_US is 30/360 Bond Basis wherever the period does not start on the last day of February, 14 of 14', () => {
  const rows = ISDA.filter(([a]) => !['02-28', '02-29'].includes(a.slice(5)));
  assert.equal(rows.length, 14);
  for (const [a, b, bond] of rows) assert.equal(days(a, b, 'THIRTY_360_US'), +bond, `${a} to ${b}`);
});
test('D-1 MSRB Rule G-33: June 15 to July 1 is 16 days, June 15 to September 1 is 76', () => {
  assert.deepEqual(['2026-07-01', '2026-09-01'].map(end => days('2026-06-15', end, 'THIRTY_360_US')), [16, 76]);
});
test('D-1 FINRA Rule 11620: the table of elapsed days', () => {
  for (const [a, b, n] of [
    ['2026-04-01', '2026-04-30', 29], ['2026-03-01', '2026-03-31', 30], ['2026-03-01', '2026-04-01', 30], ['2026-02-01', '2026-02-28', 27], ['2026-02-23', '2026-03-03', 10], ['2026-05-15', '2026-06-06', 21],
    ['2026-03-30', '2026-04-01', 1], ['2026-03-31', '2026-04-01', 1], ['2026-03-31', '2026-04-30', 30], ['2026-04-30', '2026-05-31', 30], ['2026-03-31', '2026-05-01', 31],
  ]) assert.equal(days(a, b, 'THIRTY_360_US'), n, `${a} to ${b}`);
});
test('D-2 Official comment to K.S.A. 16a-2-103, a loan due on the 31st: December 31 to January 31 is 30 days, January 31 to February 28 is 30, January 31 to February 27 is 27', () => {
  const loan = { startDate: '2026-12-31', dueDay: 31, principalCents: 1000000, annualRateBps: 3600, termMonths: 24, interestOnlyPeriods: 12, billingModel: 'DAILY_SIMPLE_INTEREST' }; // $10.00 a day
  const owed = day => report({ ...loan, snapshotDate: day }).summary.payoffQuoteCents - 1000000;
  assert.deepEqual([owed('2027-01-31'), owed('2027-02-27') - owed('2027-01-31'), owed('2027-02-28') - owed('2027-01-31')].map(usd), ['300.00', '270.00', '300.00']);
});
test('D-2 FIX code 22 (30E3/360, ISO 15022 code A013): with payments on the 15th and at the end of the month, February 28 is day 30', () => {
  const loan = { startDate: '2026-12-31', dueDays: [15, 31], paymentFrequency: 'SEMI_MONTHLY', principalCents: 1000000, annualRateBps: 1200, termMonths: 48, interestOnlyPeriods: 24, billingModel: 'DAILY_SIMPLE_INTEREST' };
  const bills = report({ ...loan, snapshotDate: '2027-03-31' }).bills.filter(b => b.dueDate >= '2027-02-15' && b.dueDate <= '2027-03-31');
  assert.deepEqual(bills.map(b => `${b.dueDate} ${usd(b.scheduledInterestCents)}`), ['2027-02-15 50.00', '2027-02-28 50.00', '2027-03-15 50.00', '2027-03-31 50.00']);
});
test('D-2 FIX code 21 (30E2/360, ISO 15022 code A012): due on the 29th, 30th or 31st, every month is 30 days, February too', () => {
  for (const dueDay of [29, 30, 31]) for (const billingModel of ['DAILY_SIMPLE_INTEREST', 'AMORTIZED', 'MONTHLY_ON_BALANCE']) {
    const { bills } = report({ startDate: `2026-12-${dueDay}`, dueDay, principalCents: 1000000, annualRateBps: 1200, termMonths: 24, interestOnlyPeriods: 12, billingModel, snapshotDate: '2027-12-31' });
    assert.deepEqual(new Set(bills.slice(0, 12).map(b => usd(b.scheduledInterestCents))), new Set(['100.00']), `${billingModel}, due on the ${dueDay}th`);
  }
});
test('D-2 THIRTY_360_US scheduled month ends: due on the 31st is $100.00 every month ($1,200.00 year), and [15, 31] Feb 28 / Mar 31 are $50.00 (#210)', () => {
  const io = report({ startDate: '2027-01-10', firstDueDate: '2027-01-31', dueDay: 31, convention: 'THIRTY_360_US', principalCents: 1000000, annualRateBps: 1200, termMonths: 24, interestOnlyPeriods: 12, billingModel: 'DAILY_SIMPLE_INTEREST', snapshotDate: '2028-01-10' });
  assert.equal(usd(io.bills[0].scheduledInterestCents), '66.67');
  assert.equal(usd(io.summary.payoffQuoteCents), '11200.00');
  const semi = report({ startDate: '2026-12-31', dueDays: [15, 31], paymentFrequency: 'SEMI_MONTHLY', convention: 'THIRTY_360_US', principalCents: 1000000, annualRateBps: 1200, termMonths: 48, interestOnlyPeriods: 24, billingModel: 'DAILY_SIMPLE_INTEREST', snapshotDate: '2027-03-31' });
  const bills = semi.bills.filter(b => b.dueDate >= '2027-02-15' && b.dueDate <= '2027-03-31');
  assert.deepEqual(bills.map(b => `${b.dueDate} ${usd(b.scheduledInterestCents)}`), ['2027-02-15 50.00', '2027-02-28 50.00', '2027-03-15 50.00', '2027-03-31 50.00']);
});
test('D-1 ISDA paper of June 3, 1999, 10,000.00 at 10%: Actual/Actual (ISDA), 8 of 8', () => {
  for (const [a, b, printed] of [['2003-11-01', '2004-05-01', '497.72'], ['1999-02-01', '1999-07-01', '410.96'], ['1999-07-01', '2000-07-01', '1001.38'], ['2002-08-15', '2003-07-15', '915.07'], ['2003-07-15', '2004-01-15', '504.00'], ['1999-07-30', '2000-01-30', '503.89'], ['2000-01-30', '2000-06-30', '415.30'], ['1999-11-30', '2000-04-30', '415.54']])
    assert.equal(interest(10000, 10, a, b, 'ACTUAL_ACTUAL'), printed, `${a} to ${b}`);
});
test('D-1 The same paper: Actual/Actual (ICMA) for whole periods, 4 of 4', () => {
  for (const [a, b, printed] of [['2003-11-01', '2004-05-01', '500.00'], ['1999-07-01', '2000-07-01', '1000.00'], ['2003-07-15', '2004-01-15', '500.00'], ['1999-07-30', '2000-01-30', '500.00']]) assert.equal(interest(10000, 10, a, b, 'ACTUAL_ACTUAL_ICMA'), printed, `${a} to ${b}`);
});

// --- Due dates, interest, payments
test('M-1 RFC 7529, SKIP=BACKWARD: monthly on the 31st is January 31, February 28, March 31, April 30, and it goes back to the 31st', () => {
  const { bills } = report({ startDate: '2026-12-31', dueDay: 31, principalCents: 1000000, annualRateBps: 1200, termMonths: 12 });
  assert.deepEqual(bills.slice(0, 5).map(b => b.dueDate), ['2027-01-31', '2027-02-28', '2027-03-31', '2027-04-30', '2027-05-31']);
});
test('M-2 Illinois 38 IAC 110.80(c): MONTHLY_ON_BALANCE charges 1/30 of a month with ACTUAL_360 ($33.33) and 1/365 of the year with ACTUAL_365 ($32.88) for both a short first bill and a 10-day payoff', () => {
  const shortBill = convention => usd(report({ startDate: '2026-01-22', firstDueDate: '2026-02-01', principalCents: 1000000, annualRateBps: 1200, termMonths: 12, convention, partialMonths: 'BY_DAYS', snapshotDate: '2026-02-01' }).bills[0].scheduledInterestCents);
  const payoff10d = convention => usd(report({ startDate: '2026-01-10', firstDueDate: '2026-02-10', principalCents: 1000000, annualRateBps: 1200, termMonths: 12, convention, snapshotDate: '2026-01-20' }).summary.accruedInterestToSnapshotCents);
  const wholeMonth = convention => usd(report({ startDate: '2026-01-10', firstDueDate: '2026-02-10', principalCents: 1000000, annualRateBps: 1200, termMonths: 12, convention, snapshotDate: '2026-02-10' }).summary.accruedInterestToSnapshotCents);
  assert.deepEqual([shortBill('ACTUAL_360'), payoff10d('ACTUAL_360'), wholeMonth('ACTUAL_360')], ['33.33', '33.33', '100.00']);
  assert.deepEqual([shortBill('ACTUAL_365'), payoff10d('ACTUAL_365'), wholeMonth('ACTUAL_365')], ['32.88', '32.88', '100.00']);
});
test('D-1 5 CFR 1315.17(b)(2): $1,500.00 at 6.5%, 10 days late, a year of 360 days: $2.71', () => assert.equal(interest(1500, 6.5, '2026-04-01', '2026-04-11', 'ACTUAL_360'), '2.71'));
// Line 8 of the printed table is a cent low (2,144.01 x 10% / 12 = 17.8668, printed as 17.86), and so are the balances after it, so only lines 1 to 7 are compared.
test('I-2 Wisconsin DFI, actuarial method: $5,000.00 at 10%, 12 months, lines 1 to 7 of the printed schedule', () => {
  const printed = ['41.67 397.91 4602.09', '38.35 401.23 4200.86', '35.01 404.57 3796.29', '31.64 407.94 3388.35', '28.24 411.34 2977.01', '24.81 414.77 2562.24', '21.35 418.23 2144.01'];
  const { schedule } = tp.calculateLoanSchedule('2026-01-01', 500000, 1000, 12);
  assert.deepEqual(schedule.slice(0, 7).map(r => [r.interestCents, r.principalCents, r.closingCents].map(usd).join(' ')), printed);
  const { bills } = report({ startDate: '2026-01-01', dueDay: 1, principalCents: 500000, annualRateBps: 1000, termMonths: 12, contractPaymentCents: 43958, billingModel: 'AMORTIZED' });
  assert.deepEqual(bills.slice(0, 7).map(b => [b.scheduledInterestCents, b.scheduledPrincipalCents, b.openingBalanceCents - b.scheduledPrincipalCents].map(usd).join(' ')), printed);
  assert.deepEqual(new Set(schedule.slice(0, 7).map(r => usd(r.paymentCents))), new Set(['439.58']));
});
test('I-4 United States Rule, Story v. Livingston, 38 U.S. 359, 371 (1839): a payment goes to interest first, and interest it does not cover is not added to the principal', () => {
  const { steps } = tp.replayDsiLoan({ startDate: '2026-01-01', principalCents: 1000000, annualRateBps: 1200, convention: 'ACTUAL_365', roundingMode: 'ROUND_HALF_UP', asOf: '2026-04-01', payments: [{ id: 'short', date: '2026-02-01', amountCents: 5000 }, { id: 'full', date: '2026-03-01', amountCents: 50000 }] });
  const [short, full] = steps.filter(s => s.paymentCents > 0);
  assert.deepEqual([short.appliedInterestCents, short.appliedPrincipalCents, short.closingUnpaidInterestCents, short.closingPrincipalCents].map(usd), ['50.00', '0.00', '51.92', '10000.00']); // 31 days: $101.92
  assert.deepEqual([full.accruedInterestCents, full.appliedInterestCents, full.appliedPrincipalCents].map(usd), ['92.05', '143.97', '356.03']); // 28 days on $10,000.00, not on $10,051.92
});
test('L-1 Retail credit classification policy, 65 FR 36903 (June 12, 2000): half payments of a $300.00 bill for six months leave $900.00, three full months past due', () => {
  const due = ['01', '02', '03', '04', '05', '06'].map(m => `2027-${m}-01`);
  const r = report({ startDate: '2026-12-01', snapshotDate: '2027-06-01', principalCents: 360000, annualRateBps: 0, termMonths: 12, billingModel: 'DAILY_SIMPLE_INTEREST', deposits: due.map((effectiveDate, i) => ({ id: `d${i}`, effectiveDate, amountCents: 15000 })) });
  const late = r.bills.filter(b => b.dueDate <= '2027-06-01' && b.remainingDueCents > 0);
  assert.deepEqual([late.length, usd(late.reduce((sum, b) => sum + b.remainingDueCents, 0))], [3, '900.00']);
});

// --- Rounding
test('R-1 NIST SP 811 B.7.1: exactly half goes to the even digit, 6.9749515 to 6.974952 and 6.9749505 to 6.974950', () => {
  const even = x => tp.compareRoundingModes(x, 6).rows.find(r => r.mode === 'ROUND_HALF_EVEN');
  assert.deepEqual(['6.9749515', '6.9749505'].map(x => even(x).rounded), ['6.974952', '6.974950']);
});

// --- Rules without a printed example, worked by hand on $10,000.00 at 12%, 36 payments of $332.14 due on the 1st. A month of interest is $100.00.
const models = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
const plain = { startDate: '2027-01-01', dueDay: 1, principalCents: 1000000, annualRateBps: 1200, termMonths: 36, contractPaymentCents: 33214 };
test('D-3 Official comment 17(c)(3)-1.ii: 1/360 of the yearly rate for each of 365 days has to show in the APR: 12.16% with ACTUAL_360, 12.00% with ACTUAL_365', () => {
  const rate = convention => report({ ...plain, billingModel: 'DAILY_SIMPLE_INTEREST', convention }).tila.annualPercentageRatePct.toFixed(2);
  assert.deepEqual([rate('ACTUAL_360'), rate('ACTUAL_365')], ['12.16', '12.00']);
});
test('I-1 Texas, 7 TAC 84.102(21): a daily rate of 1/365, credited as of the time received: $332.14 on January 21 pays 20 days of interest, $65.75, on February 1 31 days, $101.92', () => {
  const interestPaid = day => usd(report({ ...plain, billingModel: 'DAILY_SIMPLE_INTEREST', convention: 'ACTUAL_365', snapshotDate: day, deposits: [{ id: 'd', effectiveDate: day, amountCents: 33214 }] }).depositTraces[0].allocatedInterestCents);
  assert.deepEqual(['2027-01-21', '2027-02-01'].map(interestPaid), ['65.75', '101.92']);
});
test('I-3 Official Kansas comment 2: by due dates, a February payment that is still missing on March 1 changes no interest: $100.00 + $97.68; counted from the day received it is $100.00 + $100.00', () => {
  const owed = regularPaymentsCountFrom => usd(report({ ...plain, billingModel: 'MONTHLY_ON_BALANCE', regularPaymentsCountFrom, snapshotDate: '2027-03-01' }).summary.payoffQuoteCents - 1000000);
  assert.deepEqual(['DUE_DATE', 'RECEIVED'].map(owed), ['197.68', '200.00']);
});
test('I-5 24 CFR 203.558(a): $1,000.00 extra on January 16 lowers the interest from that day, 15 days on $10,000.00 and 15 on $9,000.00 = $95.00', () => {
  for (const billingModel of models) {
    const { bills } = report({ ...plain, contractPaymentCents: undefined, interestOnlyPeriods: 12, billingModel, snapshotDate: '2027-02-01', deposits: [{ id: 'extra', effectiveDate: '2027-01-16', amountCents: 100000, applyTo: ['PRINCIPAL'], ...(billingModel === 'MONTHLY_ON_BALANCE' ? { extraPrincipalRule: 'BY_DAYS' } : {}) }] });
    assert.equal(usd(bills[0].scheduledInterestCents), '95.00', billingModel);
  }
});
test('P-1 34 CFR 685.211(a)(1)(i) takes charges, interest, principal; 24 CFR 203.24(a) takes late charges last. $332.14 with a $25.00 fee open', () => {
  for (const billingModel of models) for (const [customWaterfall, expected] of [[['FEES', 'INTEREST', 'PRINCIPAL'], '25.00 100.00 207.14'], [['INTEREST', 'PRINCIPAL', 'FEES'], '0.00 100.00 232.14']]) {
    const { depositTraces: [paid] } = report({ ...plain, billingModel, snapshotDate: '2027-02-01', allocationStrategy: 'CUSTOM_ORDER', customWaterfall, fees: [{ id: 'fee', effectiveDate: '2027-01-20', amountCents: 2500, label: 'returned payment' }], deposits: [{ id: 'd', effectiveDate: '2027-02-01', amountCents: 33214 }] });
    assert.equal([paid.allocatedFeesCents, paid.allocatedInterestCents, paid.allocatedPrincipalCents].map(usd).join(' '), expected, `${billingModel} ${customWaterfall}`);
  }
});
test('P-1 waterfallScope: AMORTIZED PER_BILL vs ALL_DUE_BILLS across two past-due bills; DSI and MOB refuse PER_BILL (#211)', () => {
  const twoDue = { ...plain, billingModel: 'AMORTIZED', snapshotDate: '2027-03-01', deposits: [{ id: 'd', effectiveDate: '2027-03-01', amountCents: 15000 }] };
  const perBill = report({ ...twoDue, waterfallScope: 'PER_BILL' });
  const allDue = report({ ...twoDue, waterfallScope: 'ALL_DUE_BILLS' });
  assert.equal(usd(perBill.bills[0].paidInterestCents), '100.00');
  assert.equal(usd(perBill.bills[0].paidPrincipalCents), '50.00');
  assert.equal(usd(allDue.bills[0].paidInterestCents), '100.00');
  assert.equal(usd(allDue.bills[0].paidPrincipalCents), '0.00');
  assert.equal(usd(allDue.bills[1].paidInterestCents), '50.00');
  for (const billingModel of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE']) {
    assert.throws(() => report({ ...plain, billingModel, waterfallScope: 'PER_BILL' }), /PER_BILL/);
  }
});
test('E-2 38 CFR 36.4311: a loan paid in full on January 16 owes 15 days of interest, $50.00, and nothing after that day', () => {
  for (const billingModel of models) assert.equal(usd(report({ ...plain, billingModel, snapshotDate: '2027-01-16' }).summary.payoffQuoteCents), '10050.00', billingModel);
});
test('L-2 16 CFR 444.4: February is 19 days late and gets a late fee; March to June are full and on time, so an unpaid late fee brings no second one', () => {
  for (const billingModel of models) {
    const deposits = ['2027-02-20', '2027-03-01', '2027-04-01', '2027-05-01', '2027-06-01'].map((effectiveDate, i) => ({ id: `d${i}`, effectiveDate, amountCents: 33214 }));
    const { lateFees } = report({ ...plain, billingModel, snapshotDate: '2027-06-20', deposits, lateFeeRule: { graceDays: 15, calculation: { mode: 'FLAT_CENTS', flatCents: 1500 }, applyToLoan: true } });
    assert.deepEqual(lateFees.filter(f => f.expectedFeeCents > 0).map(f => f.dueDate), ['2027-02-01'], billingModel);
  }
});
test('L-3 50 U.S.C. 3937(a)(3): 6% from April to June lowers each payment by the interest forgiven for that month, and the principal goes down as before', () => {
  for (const billingModel of models) {
    const before = report({ ...plain, billingModel }).bills, after = report({ ...plain, billingModel, changes: [{ type: 'RATE', id: 'service', effectiveDate: '2027-04-01', until: '2027-07-01', annualRateBps: 600, payment: 'REDUCE_BY_INTEREST_SAVED' }] }).bills;
    for (const i of [3, 4, 5]) { // the bills of May, June and July are for April, May and June
      const forgiven = before[i].scheduledInterestCents - after[i].scheduledInterestCents;
      assert.ok(Math.abs(forgiven - before[i].scheduledInterestCents / 2) <= 0.5, `${billingModel} ${before[i].dueDate}: half of the interest`);
      assert.equal(after[i].totalDueCents, before[i].totalDueCents - forgiven, `${billingModel} ${before[i].dueDate}`);
    }
  }
});
test('R-2 ROUND_TO_EVEN is not the rounding of NIST and IEEE 754 (ROUND_HALF_EVEN): 3.1 becomes 4, not 3', () => {
  const at = mode => tp.compareRoundingModes('3.1', 0).rows.find(r => r.mode === mode).rounded;
  assert.deepEqual([at('ROUND_HALF_EVEN'), at('ROUND_TO_EVEN')], ['3', '4']);
});
test('R-3 Official comment 17(c)(3)-1.i: the last payment takes the cents that whole-cent payments leave over: 35 of $332.14 and one of $332.28', () => {
  for (const billingModel of models) assert.deepEqual(report({ ...plain, billingModel }).bills.map(b => usd(b.totalDueCents)), [...times(35, '332.14'), '332.28'], billingModel);
});

// --- Phase A: remaining 6 Appendix J examples via calculateDatedApr (21/21 total), D-4, M-3, L-1 90% rule, and E-1
const expandPayments = (groups, step) => {
  const out = [];
  for (const [startIso, amt, count] of groups) {
    for (let k = 0; k < count; k++) {
      out.push({ date: step(startIso, k), amountCents: cents(amt) });
    }
  }
  return out;
};
const addMonthsIso = (iso, delta) => {
  const [y, m, d] = iso.split('-').map(Number);
  const total = y * 12 + (m - 1) + delta;
  const ny = Math.floor(total / 12);
  const nm = (total % 12) + 1;
  const last = new Date(Date.UTC(ny, nm, 0)).getUTCDate();
  return `${String(ny).padStart(4, '0')}-${String(nm).padStart(2, '0')}-${String(Math.min(d, last)).padStart(2, '0')}`;
};
const addDaysIso = (iso, days) => {
  const [y, m, d] = iso.split('-').map(Number);
  const dt = new Date(Date.UTC(y, m - 1, d + days));
  return `${String(dt.getUTCFullYear()).padStart(4, '0')}-${String(dt.getUTCMonth() + 1).padStart(2, '0')}-${String(dt.getUTCDate()).padStart(2, '0')}`;
};
for (const [label, printed, input] of [
  ['(c)(1)(iv) quarterly, long first period', '8.97', { advances: [{ date: '1978-05-23', amountCents: 1000000 }], payments: expandPayments([['1978-10-01', 385, 40]], (s, k) => addMonthsIso(s, k * 3)), unitPeriod: 'QUARTERLY' }],
  ['(c)(2)(ii) every 4 weeks, irregular first payment', '28.50', { advances: [{ date: '1978-03-18', amountCents: 40000 }], payments: expandPayments([['1978-04-20', 39.5, 1], ['1978-05-18', 38.31, 11]], (s, k) => addDaysIso(s, k * 28)), unitPeriod: 'EVERY_FOUR_WEEKS' }],
  ['(c)(4)(ii) every 2 months, irregular first and last', '7.30', { advances: [{ date: '1978-01-10', amountCents: 800000 }], payments: expandPayments([['1978-03-01', 449.36, 1], ['1978-05-01', 465, 18], ['1981-05-01', 200, 1]], (s, k) => addMonthsIso(s, k * 2)), unitPeriod: 'BI_MONTHLY' }],
  ['(c)(6)(i) every 4 weeks, skipped payments', '12.00', { advances: [{ date: '1978-01-25', amountCents: 213500 }], payments: expandPayments([['1978-02-20', 100, 9], ['1978-11-13', 100, 6], ['1979-05-14', 100, 6], ['1979-11-12', 100, 3]], (s, k) => addDaysIso(s, k * 28)), unitPeriod: 'EVERY_FOUR_WEEKS' }],
  ['(c)(6)(ii) skipped payments and single payments', '10.22', { advances: [{ date: '1978-03-03', amountCents: 735000 }], payments: expandPayments([['1978-09-15', 1000, 3], ['1979-03-15', 2000, 1], ['1979-09-15', 750, 3], ['1980-02-01', 1000, 1]], (s, k) => addMonthsIso(s, k)), unitPeriod: 'MONTHLY' }],
  ['(c)(7)(ii) student loan, 8 advances, payment before first advance', '32.04', { advances: [['1978-09-05', 1800], ['1979-09-05', 1800], ['1980-09-05', 1800], ['1981-09-05', 1800], ['1979-01-05', 1000], ['1980-01-05', 1000], ['1981-01-05', 1000], ['1982-01-05', 1000]].map(([date, a]) => ({ date, amountCents: cents(a) })), payments: expandPayments([['1978-07-01', 240, 50]], (s, k) => addMonthsIso(s, k)), unitPeriod: 'MONTHLY' }],
]) {
  test(`A-1 Appendix J ${label} via calculateDatedApr: ${printed}%`, () => {
    assert.equal(tp.calculateDatedApr(input).annualPercentageRatePct.toFixed(2), printed);
  });
}

test('D-4 K.S.A. 16a-2-103(4): ignoreLeapDay excludes Feb 29 from ACTUAL_365 count', () => {
  const withLeap = tp.calculatePeriodInterest({ startDate: '2024-02-01', endDate: '2024-03-01', principalCents: 36500000, annualRateBps: 1000, convention: 'ACTUAL_365', ignoreLeapDay: false });
  const noLeap = tp.calculatePeriodInterest({ startDate: '2024-02-01', endDate: '2024-03-01', principalCents: 36500000, annualRateBps: 1000, convention: 'ACTUAL_365', ignoreLeapDay: true });
  assert.deepEqual([withLeap.interestCents, noLeap.leapDaysIgnored, noLeap.interestCents], [290000, 1, 280000]);
});

test('M-3 NY 3 NYCRR 401.10(b) and MN R. 2675.4170: Jan 10 to Mar 1, 2027 gives $173.33 NY, $163.33 MN, $170.00 unified', () => {
  const run = oddDaysPlacement => usd(tp.calculatePeriodInterest({ startDate: '2027-01-10', endDate: '2027-03-01', principalCents: 1000000, annualRateBps: 1200, convention: 'THIRTY_360', oddDaysPlacement }).interestCents);
  assert.deepEqual(['BEFORE_FULL_MONTHS', 'AFTER_FULL_MONTHS', 'UNIFIED'].map(run), ['173.33', '163.33', '170.00']);
});

test('L-1 65 FR 36903 90% rule: paying 90% satisfies delinquency; 89.999% marks past due; mutually exclusive with delinquencyThresholdCents', () => {
  const base = { startDate: '2027-01-01', snapshotDate: '2027-03-01', principalCents: 1200000, annualRateBps: 0, termMonths: 12, billingModel: 'AMORTIZED', delinquencyThresholdPctBps: 9000 };
  const ok = report({ ...base, deposits: [{ id: 'p1', effectiveDate: '2027-02-01', amountCents: 90000 }] });
  const late = report({ ...base, deposits: [{ id: 'p1', effectiveDate: '2027-02-01', amountCents: 89999 }] });
  assert.equal(ok.highlights.isPastDue, false);
  assert.equal(ok.bills[0].daysPastDue, 0);
  assert.equal(late.highlights.isPastDue, true);
  assert.ok(late.bills[0].daysPastDue > 0);
  assert.throws(() => report({ ...base, delinquencyThresholdCents: 100 }), /mutually exclusive/);
});

test('E-1 15 U.S.C. 1615(b): RULE_OF_78 emits warning over 61 months and matches Rule-of-78 formula; ACTUARIAL matches schedule', () => {
  const short78 = tp.calculatePrecomputedRebate({ principalCents: 1000000, totalPrecomputedInterestCents: 78000, totalMonths: 12, elapsedMonths: 1, method: 'RULE_OF_78' });
  const long78 = tp.calculatePrecomputedRebate({ principalCents: 1000000, totalPrecomputedInterestCents: 100000, totalMonths: 72, elapsedMonths: 12, method: 'RULE_OF_78' });
  const act = tp.calculatePrecomputedRebate({ principalCents: 1000000, totalPrecomputedInterestCents: 66185, totalMonths: 12, elapsedMonths: 1, annualRateBps: 1200, method: 'ACTUARIAL' });
  assert.deepEqual([short78.earnedInterestCents, short78.unearnedRebateCents, short78.warnings], [12000, 66000, []]);
  assert.deepEqual(long78.warnings, ['RULE_OF_78_PROHIBITED_OVER_61_MONTHS']);
  assert.deepEqual([act.earnedInterestCents, act.unearnedRebateCents], [10000, 56185]);
});

test('E-3 ADR 0017: MOB creditUnusedDaysOnPayoff true refunds prepaid days and SAME_DAY makes split payoffs match one payment', () => {
  const base = {
    id: 'E3', name: 'E3', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12,
    billingModel: 'MONTHLY_ON_BALANCE', convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP',
    partialMonths: { extraPrincipal: 'BY_DAYS' },
  };
  const sameDay = { ...base, creditUnusedDaysOnPayoff: 'SAME_DAY', snapshotDate: '2026-01-20' };
  const quote = tp.evaluateServicingLoan({ ...sameDay, deposits: [] }).summary.payoffQuoteCents;
  const half = Math.floor(quote / 2);
  const afterSplit = tp.evaluateServicingLoan({
    ...sameDay,
    deposits: [{ id: 'P1', effectiveDate: '2026-01-20', amountCents: half }, { id: 'P2', effectiveDate: '2026-01-20', amountCents: quote - half }],
  });
  assert.equal(afterSplit.summary.payoffQuoteCents, 0);
  assert.equal(afterSplit.summary.unallocatedOverpaymentCents, 0);
  const prior = { ...base, creditUnusedDaysOnPayoff: true, snapshotDate: '2026-01-20', deposits: [{ id: 'P1', effectiveDate: '2026-01-20', amountCents: 88_849 }] };
  assert.equal(tp.evaluateServicingLoan(prior).summary.payoffQuoteCents, 921_151 - 3_667);
});

// --- Phase B: Mortgage servicing (H-1..H-4)
test('H-1 12 CFR 1024.17 aggregate escrow caps cushion at 2 months and flags $50+ surplus', () => {
  const base = { disbursements: [{ month: 6, amountCents: 180000 }, { month: 12, amountCents: 180000 }] };
  const exact = tp.analyzeRespaEscrow({ ...base, startingBalanceCents: 60000 });
  assert.deepEqual([exact.baseMonthlyDepositCents, exact.requiredStartingBalanceCents, exact.shortageCents], [30000, 60000, 0]);
  const surplus = tp.analyzeRespaEscrow({ ...base, startingBalanceCents: 70000 });
  assert.equal(surplus.surplusRefundRequired, true);
  assert.equal(surplus.deficiencyCents, 0);
  const neg = tp.analyzeRespaEscrow({ ...base, startingBalanceCents: -25000 });
  assert.equal(neg.deficiencyCents, 25000);
  assert.ok(neg.lowestProjectedBalanceCents < 0);
  assert.throws(() => tp.analyzeRespaEscrow({ ...base, startingBalanceCents: 60000, cushionMonths: 3 }), /cushionMonths/);
});

test('H-2 12 U.S.C. 4902 HPA PMI terminates by 78% LTV or midpoint; FHA MIP life-of-loan >90% vs 11yr', () => {
  const conv = tp.evaluatePmiSchedule({ startDate: '2026-01-01', originalPropertyValueCents: 50000000, originalLoanAmountCents: 45000000, annualRateBps: 650, termMonths: 360, pmiAnnualRateBps: 50 });
  assert.ok(conv.borrowerRequest80Period < conv.autoTermination78Period && conv.autoTermination78Period < conv.midpointPeriod);
  const fhaLife = tp.evaluatePmiSchedule({ startDate: '2026-01-01', originalPropertyValueCents: 50000000, originalLoanAmountCents: 48250000, annualRateBps: 600, termMonths: 360, pmiAnnualRateBps: 55, pmiType: 'FHA_MIP' });
  assert.equal(fhaLife.lifeOfLoanMip, true);
  const fha11 = tp.evaluatePmiSchedule({ startDate: '2026-01-01', originalPropertyValueCents: 50000000, originalLoanAmountCents: 45000000, annualRateBps: 600, termMonths: 360, pmiAnnualRateBps: 50, pmiType: 'FHA_MIP' });
  assert.equal(fha11.effectiveAutoTerminationPeriod, 132);
});

test('H-3 12 CFR 1026.19(b) ARM 5/1/5 caps clamp resets to lifetime ceiling and amortize to zero', () => {
  const arm = tp.evaluateArmSchedule({ startDate: '2026-01-01', principalCents: 40000000, termMonths: 360, initialAnnualRateBps: 500, fixedPeriods: 60, adjustmentIntervalPeriods: 12, marginBps: 275, indexRatesBps: [{ effectivePeriod: 61, indexBps: 900 }], initialCapBps: 500, periodicCapBps: 100, lifetimeCapBps: 500 });
  assert.equal(arm.maxRateBps, 1000);
  assert.equal(arm.periods.at(-1).closingBalanceCents, 0);
});

test('H-4 temporary 2-1 buydown conserves subsidy escrow to zero and passes certification', () => {
  const bd = { startDate: '2026-01-01', principalCents: 40000000, termMonths: 360, noteAnnualRateBps: 700, yearlyReductionsBps: [200, 100] };
  const rep = tp.evaluateBuydownSchedule(bd);
  assert.equal(rep.endingSubsidyBalanceCents, 0);
  assert.equal(tp.certifyMortgageServicing({ buydown: bd }).status, 'CERTIFIED');
});

// --- Phase C: Revolving credit, CARD Act & HELOC (C-1..C-3)
test('C-1 15 U.S.C. 1666c / 12 CFR 1026.53: excess payment above minimum allocates strictly to highest-APR bucket', () => {
  const r = tp.evaluateRevolvingCycle({
    cycleStartDate: '2026-01-01', cycleEndDate: '2026-01-30',
    priorStatementBalanceCents: 100000, priorMinPaymentDueCents: 5000,
    buckets: [
      { id: 'purch', kind: 'PURCHASE', openingBalanceCents: 100000, annualRateBps: 1800 },
      { id: 'cash', kind: 'CASH_ADVANCE', openingBalanceCents: 50000, annualRateBps: 2800 },
    ],
    transactions: [{ date: '2026-01-01', kind: 'PAYMENT', amountCents: 50000 }],
  });
  const purch = r.buckets.find(b => b.id === 'purch');
  const cash = r.buckets.find(b => b.id === 'cash');
  assert.deepEqual([purch.paymentsMinimumCents, purch.paymentsExcessCents, cash.paymentsExcessCents], [5000, 0, 45000]);
  const over = tp.evaluateRevolvingCycle({
    cycleStartDate: '2026-01-01', cycleEndDate: '2026-01-31',
    buckets: [{ id: 'purch', kind: 'PURCHASE', openingBalanceCents: 100000, annualRateBps: 2400 }],
    transactions: [{ date: '2026-01-20', kind: 'PAYMENT', amountCents: 150000 }],
  });
  assert.equal(over.creditBalanceCents, 48751);
});

test('C-2 12 CFR 1026.5(b)(2)(ii): grace period waives purchase interest when prior statement paid in full', () => {
  const r = tp.evaluateRevolvingCycle({
    cycleStartDate: '2026-01-01', cycleEndDate: '2026-01-30',
    priorStatementBalanceCents: 100000, priorMinPaymentDueCents: 5000, priorStatementPaidInFull: true,
    buckets: [{ id: 'purch', kind: 'PURCHASE', openingBalanceCents: 100000, annualRateBps: 2400 }],
    transactions: [{ date: '2026-01-15', kind: 'PAYMENT', amountCents: 100000 }],
  });
  assert.equal(r.gracePeriodSatisfied, true);
  assert.equal(r.buckets[0].interestCents, 0);
});

test('C-3 HELOC draw-to-repayment enforces credit limit and amortizes to zero', () => {
  const heloc = { startDate: '2026-01-01', creditLimitCents: 10000000, openingBalanceCents: 2000000, drawMonths: 12, repaymentMonths: 60, annualRateBps: 800, draws: [{ period: 6, amountCents: 3000000 }] };
  const rep = tp.evaluateHelocSchedule(heloc);
  assert.equal(rep.peakBalanceCents, 5000000);
  assert.equal(rep.periods.at(-1).closingBalanceCents, 0);
  assert.equal(tp.certifyRevolvingAccount({ heloc }).status, 'CERTIFIED');
  assert.throws(() => tp.evaluateHelocSchedule({ ...heloc, draws: [{ period: 1, amountCents: 9000000 }] }), /creditLimitCents/);
});

// --- Phase D: Commercial credit facilities, MCA & ASC 842 / IFRS 16 leasing (K-1..K-3)
test('K-1 credit facility enforces commitment cap, draws reserve, and allocates senior tranches first', () => {
  const rep = tp.evaluateCreditFacility({
    startDate: '2026-01-01', commitmentMinorUnits: 100000000, currencyMinorUnits: 2, termMonths: 6,
    annualRateBps: 800, undrawnFeeBps: 50, interestReserveMinorUnits: 1000000,
    draws: [{ period: 1, amountMinorUnits: 40000000 }, { period: 2, amountMinorUnits: 20000000 }],
    repayments: [{ period: 5, amountMinorUnits: 45000000 }],
    tranches: [
      { id: 'mezz', priority: 2, principalMinorUnits: 20000000 },
      { id: 'senior', priority: 1, principalMinorUnits: 40000000 },
    ],
  });
  assert.deepEqual([rep.totalDrawnMinorUnits, rep.endingDrawnMinorUnits], [60000000, 15000000]);
  assert.equal(rep.periods[4].trancheAllocations[0].id, 'senior');
  assert.equal(rep.periods[4].trancheAllocations[0].endingBalanceMinorUnits, 0);
  assert.equal(rep.periods[4].trancheAllocations[1].principalPaidMinorUnits, 5000000);
  assert.throws(() => tp.evaluateCreditFacility({ startDate: '2026-01-01', commitmentMinorUnits: 100000, termMonths: 3, annualRateBps: 800, draws: [{ period: 1, amountMinorUnits: 200000 }] }), /commitmentMinorUnits/);
});

test('K-2 MCA factor loan conserves payback, computes imputed APR, and supports 0-minor-unit JPY', () => {
  const usdMca = tp.evaluateMcaFactorLoan({
    startDate: '2026-01-01', advanceAmountMinorUnits: 10000000, factorRateMillionths: 1250000,
    paymentCount: 100, paymentFrequencyDays: 7, originationFeeMinorUnits: 300000, currencyMinorUnits: 2,
  });
  assert.equal(usdMca.schedule.reduce((s, r) => s + r.paymentMinorUnits, 0), usdMca.paybackAmountMinorUnits);
  assert.equal(usdMca.financeChargeMinorUnits, 2800000);
  assert.ok(usdMca.imputedAprPct > 20);
  const jpy = tp.evaluateMcaFactorLoan({
    startDate: '2026-01-01', advanceAmountMinorUnits: 1000000, factorRateMillionths: 1100000,
    paymentCount: 10, paymentFrequencyDays: 30, currencyMinorUnits: 0,
  });
  assert.deepEqual([jpy.currencyMinorUnits, jpy.paybackAmountMinorUnits], [0, 1100000]);
});

test('K-3 ASC 842 / IFRS 16 finance and operating leases converge liability and ROU asset to zero', () => {
  const fin = tp.evaluateLeaseSchedule({
    startDate: '2026-01-01', termMonths: 36, monthlyLeasePaymentMinorUnits: 100000,
    discountRateBps: 600, classification: 'FINANCE', currencyMinorUnits: 2,
  });
  assert.deepEqual([fin.periods.at(-1).closingLiabilityMinorUnits, fin.periods.at(-1).closingRouAssetMinorUnits], [0, 0]);
  assert.equal(fin.totalRouAmortizationMinorUnits, fin.initialRouAssetMinorUnits);
  const op = tp.evaluateLeaseSchedule({
    startDate: '2026-01-01', termMonths: 36, monthlyLeasePaymentMinorUnits: 100000,
    discountRateBps: 600, classification: 'OPERATING', currencyMinorUnits: 3,
  });
  assert.deepEqual([op.currencyMinorUnits, op.periods.at(-1).closingLiabilityMinorUnits, op.periods.at(-1).closingRouAssetMinorUnits, op.totalLeaseExpenseMinorUnits], [3, 0, 0, 3600000]);
});
