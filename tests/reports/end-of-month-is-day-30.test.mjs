// 30/360: a loan due at the end of the month is due on day 30, whether that's the 28th, 29th, 30th or 31st. A loan due on the 28th keeps day 28.
// A date where one period ends and the next one begins has one day number.
// Run:  node --test end-of-month-is-day-30.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = c => (c < 0 ? '-$' : '$') + (Math.abs(c) / 100).toFixed(2);
const plus = (day, n) => new Date(Date.parse(day) + n * 864e5).toISOString().slice(0, 10);
const COUNTS = ['THIRTY_360', 'THIRTY_360_US'], MODELS = ['DAILY_SIMPLE_INTEREST', 'AMORTIZED', 'MONTHLY_ON_BALANCE'];
// $10,000.00 at 12%, only interest is owed: $100.00 a month, $1,200.00 a year, $3.33 a day.
const make = (billingModel, convention, more) => ({
  id: 'L', name: 'L', startDate: '2026-09-15', principalCents: 1000000, annualRatePct: 12, termMonths: 36, interestOnlyPeriods: 30, billingModel, convention,
  roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO', deposits: [], ...(billingModel === 'MONTHLY_ON_BALANCE' && { partialMonths: 'BY_DAYS' }), ...more,
});
const TWICE = { paymentFrequency: 'SEMI_MONTHLY', termMonths: 72, interestOnlyPeriods: 60 };
const see = (loan, day) => tp.evaluateServicingLoan({ ...loan, snapshotDate: day, deposits: loan.deposits.filter(p => p.effectiveDate <= day) });
const passes = (loan, day) => tp.certifyServicingLoan({ ...loan, snapshotDate: day }).status;
const cents = (loan, day) => see(loan, day).summary.payoffQuoteCents - loan.principalCents; // nothing is paid: all the interest so far
const interest = (loan, day) => usd(cents(loan, day));
const bills = (loan, from, to) => see(loan, to).bills.filter(b => b.dueDate >= from && b.dueDate <= to).map(b => `${b.dueDate.slice(5)} ${usd(b.scheduledInterestCents)}`);

for (const billingModel of MODELS) for (const convention of COUNTS) {
  const at = `${billingModel}, ${convention}: `, loan = more => make(billingModel, convention, more);

  test(at + 'due on the 15th and the 31st, every half month is 15 days', () => {
    const l = loan({ ...TWICE, dueDays: [15, 31], startDate: '2026-12-31' });
    assert.deepEqual(new Set(see(l, '2028-01-31').bills.filter(b => b.dueDate <= '2028-01-31').map(b => usd(b.scheduledInterestCents))), new Set(['$50.00']));
    assert.equal(interest(l, '2027-12-31'), '$1200.00');
    assert.equal(passes(l, '2027-12-31'), 'CERTIFIED');
  });
  test(at + 'the first bill, from January 10 to January 31, is 20 days', () => {
    assert.deepEqual(bills(loan({ startDate: '2027-01-10', dueDay: 31, firstDueDate: '2027-01-31' }), '2027-01-31', '2027-03-31'), ['01-31 $66.67', '02-28 $100.00', '03-31 $100.00']);
  });
  test(at + 'due on the 15th and at the end of the month, the halves around February 28 are 15 and 15 days, whatever day the loan started on', () => {
    for (const dueDays of [[15, 30], [15, 31]]) for (const day of ['05', '15', '20', '31'])
      assert.deepEqual(bills(loan({ ...TWICE, dueDays, startDate: `2027-01-${day}` }), '2027-02-28', '2027-03-15'), ['02-28 $50.00', '03-15 $50.00'], `${dueDays}, started January ${day}`);
  });
  test(at + 'due on the 31st, the first bill from January 28 to February 28 is 32 days, not a month', () => {
    const l = loan({ startDate: '2027-01-28', dueDay: 31, firstDueDate: '2027-02-28' });
    assert.deepEqual(bills(l, '2027-02-28', '2027-03-31'), ['02-28 $106.67', '03-31 $100.00']);
    assert.equal(interest(l, '2028-01-28'), '$1200.00');
  });
  test(at + 'a due date moved to February 28: the year still costs $1,200.00', () => {
    for (const [dueDay, dueDate, more] of [[31, '2027-01-31', {}], [30, '2027-01-30', {}], [15, '2027-02-15', {}], [15, '2027-02-15', { dueDay: 31 }], [31, '2027-01-31', { dueDay: 31 }]]) {
      const l = loan({ dueDay, changes: [{ type: 'DUE_DATE', id: 'c', effectiveDate: '2027-01-20', dueDate, newDueDate: '2027-02-28', ...more }] });
      assert.equal(interest(l, '2027-09-15'), '$1200.00', `due on day ${dueDay}, ${JSON.stringify(more)}`);
      assert.equal(passes(l, '2027-09-15'), 'CERTIFIED');
    }
  });
  test(at + 'a year costs $1,200.00 from every start day and for every due day', () => {
    const wrong = [];
    for (let k = 0; k < 365; k += 7) {
      const startDate = plus('2025-03-01', k), end = `${Number(startDate.slice(0, 4)) + 1}${startDate.slice(4)}`;
      if (Number(startDate.slice(8)) > 28) continue; // from a 29th, 30th or 31st the payoff day a year later is the question, not the due dates
      // MONTHLY_ON_BALANCE twice a month: a half is 1/24 of a year by definition, so a year that begins inside one isn't 360 days
      const due = [...[1, 15, 29, 30, 31].map(dueDay => ({ dueDay })), ...(billingModel === 'MONTHLY_ON_BALANCE' ? [] : [[15, 31], [16, 31], [15, 30], [1, 15]].map(dueDays => ({ ...TWICE, dueDays })))];
      for (const more of due) { const cost = cents(loan({ ...more, startDate }), end); if (Math.abs(cost - 120000) > 1) wrong.push(`${startDate}, due ${more.dueDay ?? more.dueDays}: ${usd(cost)}`); }
    }
    assert.deepEqual(wrong, []);
  });
}

// A new agreement or rhythm in the middle of a month.
for (const billingModel of MODELS) {
  const loan = more => make(billingModel, 'THIRTY_360_US', { termMonths: 24, interestOnlyPeriods: 0, startDate: '2026-01-15', ...more });
  const agreed = (type, effectiveDate, firstDueDate) => ({ changes: [{ type, id: 'c', effectiveDate, firstDueDate, ...(type === 'MODIFY' ? { payments: 24 } : { paymentFrequency: 'SEMI_MONTHLY' }) }] });
  for (const type of billingModel === 'DAILY_SIMPLE_INTEREST' ? ['MODIFY', 'FREQUENCY'] : ['MODIFY']) {
    test(`${billingModel}, THIRTY_360_US: ${type} on May 31 costs the same as on May 30`, () => {
      const [on30, on31] = ['2026-05-30', '2026-05-31'].map(day => cents(loan(agreed(type, day, '2026-06-15')), '2026-07-20'));
      assert.ok(Math.abs(on31 - on30) <= 1, `${usd(on31)} instead of ${usd(on30)}`);
    });
  }
  test(`${billingModel}, THIRTY_360_US, due on the 31st: April 30 to May 31 is 30 days, also with a new agreement on May 12`, () => {
    const cost = convention => interest({ ...loan({ dueDay: 31, startDate: '2026-01-31', ...agreed('MODIFY', '2026-05-12', '2026-05-31') }), convention }, '2026-05-31');
    assert.equal(cost('THIRTY_360_US'), cost('THIRTY_360'));
  });
}

// Paid back in a year, twice a month: $10,000.00 at 12% from December 31, due on the 15th and the 31st, 24 payments of $443.21.
const yearLoan = (billingModel, more) => ({ ...make(billingModel, 'THIRTY_360_US'), startDate: '2025-12-31', paymentFrequency: 'SEMI_MONTHLY', dueDays: [15, 31], termMonths: 24, interestOnlyPeriods: 0, ...more });
const paidOnTime = (loan, n) => {
  const l = { ...loan, deposits: [] };
  for (const { dueDate } of see(l, l.startDate).bills.slice(0, n)) l.deposits.push({ id: dueDate, effectiveDate: dueDate, amountCents: see(l, dueDate).bills.find(b => b.dueDate === dueDate).remainingDueCents });
  return l;
};
const handedOver = (loan, day) => {
  const s = see(loan, day).closingSnapshot;
  return { ...loan, startDate: day, opening: s, principalCents: s.principalCents, termMonths: s.paymentsLeft, contractPaymentCents: s.regularPaymentCents, deposits: loan.deposits.filter(p => p.effectiveDate > day) };
};
const CHANGES = {
  'April 15 moved to April 20': { type: 'DUE_DATE', dueDate: '2026-04-15', newDueDate: '2026-04-20' }, 'March 31 skipped': { type: 'SKIP', dueDate: '2026-03-31', interest: 'NEXT_PAYMENTS' },
  'three more payments': { type: 'TERM', addPayments: 3, payment: 'RECALCULATE' }, '9% from now on': { type: 'RATE', annualRatePct: 9, payment: 'RECALCULATE' }, '$1,000.00 forgiven': { type: 'FORGIVE', principalCents: 100000 },
};
for (const billingModel of ['DAILY_SIMPLE_INTEREST', 'AMORTIZED']) {
  test(`${billingModel}: paid back in a year on the 15th and the 31st, the loan costs $636.94 with both 30/360 counts, and every day passes`, () => {
    for (const convention of COUNTS) {
      const l = paidOnTime(yearLoan(billingModel, { convention }), 24);
      assert.equal(usd(l.deposits.reduce((sum, p) => sum + p.amountCents, 0) - 1000000), '$636.94', convention);
      for (const p of l.deposits) assert.equal(passes(l, p.effectiveDate), 'CERTIFIED', `${convention}, ${p.effectiveDate}`);
    }
  });
  test(`${billingModel}: a change agreed on March 20 doesn't touch how the 31st counts`, () => {
    for (const [what, change] of Object.entries(CHANGES)) {
      const [us, plain] = ['THIRTY_360_US', 'THIRTY_360'].map(convention => paidOnTime(yearLoan(billingModel, { convention, changes: [{ id: 'C', effectiveDate: '2026-03-20', ...change }] }), 6));
      for (const day of ['2026-01-31', '2026-03-19', '2026-03-30', '2026-03-31', '2026-04-10']) { assert.equal(cents(us, day), cents(plain, day), `${what}, ${day}`); assert.equal(passes(us, day), 'CERTIFIED', `${what}, ${day}`); }
    }
  });
  for (const [what, more] of [['the 15th and the 31st', {}], ['the 16th and the 31st', { dueDays: undefined }], ['the 31st, monthly', { dueDays: undefined, paymentFrequency: 'MONTHLY', termMonths: 12 }]]) test(`${billingModel}, due on ${what}: handed over on any day from January 2 to April 30, it goes on as in one piece`, () => {
    const l = paidOnTime(JSON.parse(JSON.stringify(yearLoan(billingModel, more))), 10), wrong = [];
    for (let day = '2026-01-02'; day <= '2026-04-30'; day = plus(day, 1)) for (const due of l.deposits.map(p => p.effectiveDate).filter(d => d > day).slice(0, 2)) {
      const [next, whole] = [handedOver(l, day), l].map(x => see(x, due).summary.payoffQuoteCents);
      if (Math.abs(next - whole) > 1) wrong.push(`handed over on ${day}: ${usd(next)} on ${due}, in one piece ${usd(whole)}`);
    }
    assert.deepEqual(wrong, []);
  });
}
test('the payoff on January 31, a due date, is the one of January 30', () => {
  const l = yearLoan('DAILY_SIMPLE_INTEREST', { deposits: [{ id: 'P', effectiveDate: '2026-01-15', amountCents: 44321 }] }); // $9,606.79 is left, 15 days cost $48.03
  assert.deepEqual(['2026-01-30', '2026-01-31', '2026-02-01'].map(day => usd(see(l, day).summary.payoffQuoteCents)), ['$9654.82', '$9654.82', '$9658.03']);
});
test('keep: a payoff on the 31st inside a period that ends on another day follows the US rule, 16 days from January 15', () => {
  const day16 = COUNTS.map(convention => { const l = make('DAILY_SIMPLE_INTEREST', convention, { startDate: '2027-01-15', dueDay: 15 }); return [interest(l, '2027-01-30'), interest(l, '2027-01-31'), interest(l, '2027-02-15')]; });
  assert.deepEqual(day16, [['$50.00', '$50.00', '$100.00'], ['$50.00', '$53.33', '$100.00']]);
});
test('keep: a loan due on the 28th has day 28 in February too, so every month costs $100.00', () => {
  for (const billingModel of MODELS) for (const convention of COUNTS) for (const year of [2027, 2028]) {
    const l = make(billingModel, convention, { startDate: `${year - 1}-12-28`, dueDay: 28 }), at = `${billingModel}, ${convention}, ${year}`;
    assert.deepEqual(new Set(bills(l, `${year}-01-28`, `${year}-12-28`).map(b => b.slice(6))), new Set(['$100.00']), at);
    assert.equal(interest(l, `${year}-12-28`), '$1200.00', at);
  }
});
