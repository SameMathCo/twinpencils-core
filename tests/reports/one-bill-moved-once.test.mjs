// One bill gets another due date (dueDateOverrides). Only that bill moves: the loan stays due on its own day.
// Run:  node --test one-bill-moved-once.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = c => (c < 0 ? '-$' : '$') + (Math.abs(c) / 100).toFixed(2);
const see = (loan, day) => tp.evaluateServicingLoan({ ...loan, snapshotDate: day, deposits: loan.deposits.filter(p => p.effectiveDate <= day) });
const status = (loan, day) => tp.certifyServicingLoan({ ...loan, snapshotDate: day, deposits: loan.deposits.filter(p => p.effectiveDate <= day) }).status;
const dates = (loan, day, from, n) => see(loan, day).bills.map(b => b.dueDate).filter(d => d >= from).slice(0, n);
const MODELS = ['DAILY_SIMPLE_INTEREST', 'AMORTIZED', 'MONTHLY_ON_BALANCE'];

// $10,000.00 at 12%, 12 payments from September 15, 2026, due on the 15th. The bill of January 15 is due on January 20, once. Every bill is paid on its due date.
const make = (billingModel, convention) => {
  const loan = {
    id: 'L', name: 'L', startDate: '2026-09-15', principalCents: 1000000, annualRatePct: 12, termMonths: 12, dueDay: 15, billingModel, convention,
    ...(billingModel === 'MONTHLY_ON_BALANCE' && { partialMonths: 'BY_DAYS' }), roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO',
    dueDateOverrides: [{ period: 4, dueDate: '2027-01-20' }], deposits: [],
  };
  for (const day of dates(loan, '2026-09-15', '2026-10-01', 8)) loan.deposits.push({ id: day, effectiveDate: day, amountCents: see(loan, day).bills.find(b => b.dueDate === day).remainingDueCents });
  return loan;
};
// The loan goes to another system on `day`, with the closing snapshot as its opening.
const handOver = (loan, day) => {
  const { closingSnapshot: opening, bills } = see(loan, day), done = bills.filter(b => b.dueDate <= day).length;
  const { dueDateOverrides, ...rest } = loan;
  return {
    ...rest, startDate: day, opening, principalCents: opening.principalCents, termMonths: opening.paymentsLeft, contractPaymentCents: opening.regularPaymentCents,
    ...(done < 4 && { dueDateOverrides: [{ period: 4 - done, dueDate: '2027-01-20' }] }), deposits: loan.deposits.filter(p => p.effectiveDate > day),
  };
};

for (const billingModel of MODELS) for (const convention of ['THIRTY_360', 'ACTUAL_365']) {
  const at = `${billingModel}, ${convention}: `, loan = make(billingModel, convention);
  test(at + 'the bills after the moved one are due on the 15th', () => {
    assert.deepEqual(dates(loan, '2026-12-15', '2027-01-01', 4), ['2027-01-20', '2027-02-15', '2027-03-15', '2027-04-15']);
  });
  test(at + 'they still are when the loan goes to another system before the moved bill', () => {
    const next = handOver(loan, '2026-12-15');
    assert.equal(next.opening.dueDay, 15);
    assert.deepEqual(dates(next, '2026-12-15', '2027-01-01', 4), ['2027-01-20', '2027-02-15', '2027-03-15', '2027-04-15']);
  });
  test(at + 'and after it', () => {
    const next = handOver(loan, '2027-01-25');
    assert.equal(next.opening.dueDay, 15);
    assert.deepEqual(dates(next, '2027-01-25', '2027-01-26', 4), ['2027-02-15', '2027-03-15', '2027-04-15', '2027-05-15']);
  });
  test(at + 'both systems ask for the same payoff on February 15 and March 15', () => {
    for (const day of ['2026-12-15', '2027-01-25']) for (const due of ['2027-02-15', '2027-03-15'])
      assert.equal(usd(see(handOver(loan, day), due).summary.payoffQuoteCents), usd(see(loan, due).summary.payoffQuoteCents), `handed over on ${day}, payoff on ${due}`);
  });
  test(at + 'payments added at the end are due on the 15th', () => {
    const longer = { ...loan, changes: [{ type: 'TERM', id: 'c', effectiveDate: '2027-03-01', addPayments: 2, payment: 'RECALCULATE' }] };
    assert.deepEqual(dates(longer, '2027-03-02', '2027-09-01', 9), ['2027-09-15', '2027-10-15', '2027-11-15']);
    const skipped = { ...loan, changes: [{ type: 'SKIP', id: 'c', effectiveDate: '2027-03-01', dueDate: '2027-03-15', interest: 'NEXT_PAYMENTS', extendTerm: true }] };
    assert.deepEqual(dates(skipped, '2027-03-02', '2027-09-01', 9), ['2027-09-15', '2027-10-15']);
  });
}

// $10,000.00 at 12%, only interest is owed: every month costs $100.00 and a year $1,200.00, whichever bill is moved.
for (const billingModel of MODELS) for (const convention of ['THIRTY_360', 'ACTUAL_ACTUAL_ICMA']) test(`${billingModel}, ${convention}: only interest is owed, a moved bill changes the two bills around it and no other`, () => {
  for (const [dueDay, period, dueDate, after] of [[31, 3, '2026-12-20', '2027-02-01'], [31, 4, '2027-01-28', '2027-03-01'], [15, 4, '2027-01-20', '2027-02-16'], [15, 5, '2027-02-28', '2027-03-16']]) {
    const loan = {
      id: 'L', name: 'L', startDate: '2026-09-15', principalCents: 1000000, annualRatePct: 12, termMonths: 36, interestOnlyPeriods: 30, dueDay, ...(dueDay === 31 && { firstDueDate: '2026-10-31' }), billingModel, convention,
      ...(billingModel === 'MONTHLY_ON_BALANCE' && { partialMonths: 'BY_DAYS' }), roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO', dueDateOverrides: [{ period, dueDate }], deposits: [],
    };
    const { bills, summary } = see(loan, '2027-09-15'), name = `due on the ${dueDay}th, bill ${period} on ${dueDate}`.replace('31th', '31st');
    assert.deepEqual(bills.filter(b => b.dueDate >= after && b.dueDate <= '2027-09-15').map(b => usd(b.scheduledInterestCents)).filter(x => x !== '$100.00'), [], name);
    assert.equal(usd(summary.payoffQuoteCents - 1000000), '$1200.00', name);
    assert.equal(status(loan, '2027-09-15'), 'CERTIFIED', name);
  }
});
