// A new agreement (`MODIFY`) starts on March 10. After it, something changes the interest: a new rate, money forgiven, or interest that stops for some days.
// The days before the agreement may not be charged twice, and the later change may not be lost.
// Run:  node --test a-later-change-after-a-new-agreement.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = c => (c < 0 ? '-$' : '$') + (Math.abs(c) / 100).toFixed(2);
const MODELS = ['AMORTIZED', 'DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE'];
const LOAN = {
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1000000, annualRatePct: 12, termMonths: 12, contractPaymentCents: 88849,
  convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO',
};
const pay = (id, day, amountCents = 88849) => ({ id, effectiveDate: day, amountCents });
const paid = [pay('F', '2026-02-01'), pay('M', '2026-03-01')]; // $8,415.14 is left on March 1
const AGREED = { id: 'C', effectiveDate: '2026-03-10', type: 'MODIFY', firstDueDate: '2026-04-01', payments: 10 };
const RHYTHM = { id: 'C', effectiveDate: '2026-03-10', type: 'FREQUENCY', paymentFrequency: 'SEMI_MONTHLY', firstDueDate: '2026-04-01' };
const rate = payment => [{ id: 'R', type: 'RATE', effectiveDate: '2026-03-16', annualRatePct: 6, payment }];
const stop = (from, to) => [{ id: 'S', type: 'ACCRUAL_SUSPEND', effectiveDate: from }, { id: 'E', type: 'ACCRUAL_RESUME', effectiveDate: to }];
// Interest owed on April 1, by hand: balance x rate / 360 x days, 30-day months, each part rounded to the cent.
const LATER = {
  'nothing later': [[], 1000000 - 78849 - 79637, 2525 + 5891],                                       // 9 + 21 days at 12%
  '6% from March 16, new payment': [rate('RECALCULATE'), 841514, 2525 + 3787],                       // 9 + 6 days at 12%, 15 at 6%
  '6% from March 16, same payment': [rate('KEEP'), 841514, 2525 + 3787],
  '$1,000.00 forgiven on March 16': [[{ id: 'G', type: 'FORGIVE', effectiveDate: '2026-03-16', principalCents: 100000 }], 741514, 7916], // 15 days on $8,415.14, 15 on $7,415.14
  'no interest from March 16 to 26': [stop('2026-03-16', '2026-03-26'), 841514, 2525 + 3086],        // 9 + 11 days
  'no interest from March 6 to 26': [stop('2026-03-06', '2026-03-26'), 841514, 1403 + 1403],         // 5 + 5 days
};
const see = (loan, snapshotDate) => tp.evaluateServicingLoan({ ...loan, snapshotDate });
const failed = (loan, snapshotDate) => tp.certifyServicingLoan({ ...loan, snapshotDate }).invariants.filter(i => !i.passed).map(i => `${i.id}: ${i.detail}`);

for (const [name, agreed] of [['MODIFY', AGREED], ['FREQUENCY', RHYTHM]]) for (const [later, [more, principal, interest]] of Object.entries(LATER)) {
  for (const billingModel of ['AMORTIZED', 'DAILY_SIMPLE_INTEREST']) test(`${billingModel}, ${name}, ${later}: ${usd(principal + interest)} is owed on April 1`, () => {
    const got = see({ ...LOAN, billingModel, deposits: paid, changes: [agreed, ...more] }, '2026-04-01').summary.payoffQuoteCents;
    assert.ok(Math.abs(got - principal - interest) <= 1, `${usd(got)}, ${usd(got - principal - interest)} off`);
  });
}

// The same before the first bill of the loan is due: the agreement starts on January 10, the change follows on January 16.
const EARLY = {
  'nothing later': [[], 1000000, 10000],
  '6% from January 16, new payment': [[{ ...rate('RECALCULATE')[0], effectiveDate: '2026-01-16' }], 1000000, 5000 + 2500],                          // 15 days at 12%, 15 at 6%
  '$1,000.00 forgiven on January 16': [[{ id: 'G', type: 'FORGIVE', effectiveDate: '2026-01-16', principalCents: 100000 }], 900000, 5000 + 4500], // 15 days on $10,000.00, 15 on $9,000.00
};
for (const [name, agreed] of [['MODIFY', { ...AGREED, payments: 12 }], ['FREQUENCY', RHYTHM]]) for (const [later, [more, principal, interest]] of Object.entries(EARLY)) {
  const first = { ...agreed, effectiveDate: '2026-01-10', firstDueDate: '2026-02-01' };
  for (const billingModel of ['AMORTIZED', 'DAILY_SIMPLE_INTEREST']) test(`${billingModel}, ${name} before the first bill, ${later}: ${usd(principal + interest)} is owed on February 1`, () => {
    const got = see({ ...LOAN, billingModel, deposits: [], changes: [first, ...more] }, '2026-02-01').summary.payoffQuoteCents;
    assert.ok(Math.abs(got - principal - interest) <= 1, `${usd(got)}, ${usd(got - principal - interest)} off`);
  });
}

// Two agreements in one month and nothing else: the interest of March stays $84.16.
const TWICE = [['MODIFY, then FREQUENCY', AGREED, { ...RHYTHM, id: 'D', effectiveDate: '2026-03-16' }], ['FREQUENCY, then MODIFY', RHYTHM, { ...AGREED, id: 'D', effectiveDate: '2026-03-16' }]];
for (const [name, ...changes] of TWICE) for (const billingModel of MODELS) test(`${billingModel}, ${name}: $8499.30 is owed on April 1 and the bill shows $84.16 of interest`, () => {
  const loan = { ...LOAN, billingModel, deposits: paid, changes };
  const got = see(loan, '2026-04-01').summary.payoffQuoteCents, shown = see(loan, '2026-03-26').bills.find(b => b.dueDate === '2026-04-01').scheduledInterestCents;
  assert.ok(Math.abs(got - 849930) <= 1 && Math.abs(shown - 8416) <= 1, `${usd(got)} is owed, the bill shows ${usd(shown)}`);
});

// Every bill is paid on its due date with the amount it asks. The interest the bill showed must be the interest that is taken.
for (const [name, agreed] of [['MODIFY', AGREED], ['FREQUENCY', RHYTHM]]) for (const [later, [more]] of Object.entries(LATER)) for (const billingModel of MODELS)
  test(`${billingModel}, ${name}, ${later}: a bill takes the interest it shows`, () => {
    const loan = { ...LOAN, billingModel, deposits: [...paid], changes: [agreed, ...more] };
    const shown = see(loan, '2026-03-26').bills.filter(b => b.dueDate > '2026-03-26').slice(0, 6).map(b => [b.dueDate, b.scheduledInterestCents]);
    for (const [due, interest] of shown) {
      const before = see(loan, due);
      loan.deposits.push(pay(`P${due}`, due, before.bills.find(b => b.dueDate === due).remainingDueCents));
      const took = see(loan, due).summary.totalPaidInterestCents - before.summary.totalPaidInterestCents;
      assert.ok(Math.abs(took - interest) <= 1, `the bill of ${due} shows ${usd(interest)} and takes ${usd(took)}`);
    }
  });

// Same loan, same dates, every bill paid on its due date: `AMORTIZED` and `DAILY_SIMPLE_INTEREST` cost the same.
for (const [later, [more]] of Object.entries(LATER)) test(`MODIFY, ${later}: paid on time, both models cost the same in total`, () => {
  const total = billingModel => {
    const loan = { ...LOAN, billingModel, deposits: [...paid], changes: [AGREED, ...more] };
    for (let day = '2026-03-26', k = 0; k < 20; k++) {
      const next = see(loan, day).bills.find(b => b.dueDate > day && b.remainingDueCents > 0);
      if (!next) break;
      day = next.dueDate;
      loan.deposits.push(pay(`P${k}`, day, see(loan, day).bills.find(b => b.dueDate === day).remainingDueCents));
    }
    return loan.deposits.reduce((sum, d) => sum + d.amountCents, 0);
  };
  const daily = total('DAILY_SIMPLE_INTEREST'), amortized = total('AMORTIZED');
  assert.ok(Math.abs(amortized - daily) <= 2, `DAILY_SIMPLE_INTEREST ${usd(daily)}, AMORTIZED ${usd(amortized)}`);
});

// Two loans whose numbers are right, but the certificate says they are not.
test('AMORTIZED: $900.00 paid on a bill of $888.49, then MODIFY: the certificate passes', () => {
  const loan = { ...LOAN, billingModel: 'AMORTIZED', deposits: [pay('F', '2026-02-01', 90000)], changes: [{ ...AGREED, effectiveDate: '2026-02-10', firstDueDate: '2026-03-01', payments: 11 }] };
  assert.equal(usd(see(loan, '2026-02-10').summary.payoffQuoteCents), '$9227.63');
  assert.deepEqual(failed(loan, '2026-02-10'), []);
});
for (const billingModel of MODELS) test(`${billingModel}: money that waits (ON_DUE_DATE) is used on the new first due date: the certificate passes`, () => {
  const loan = { ...LOAN, billingModel, earlyInstallments: 'ON_DUE_DATE', deposits: [...paid, pay('X', '2026-03-05')], changes: [{ ...AGREED, firstDueDate: '2026-04-15' }] };
  for (const day of ['2026-04-14', '2026-04-15']) assert.deepEqual(failed(loan, day), [], day);
});
