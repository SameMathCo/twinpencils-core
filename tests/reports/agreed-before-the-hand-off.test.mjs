// The borrower and the lender agree on 3/24 to change a bill that comes later. The loan is handed over on 3/27, before that bill.
// The second part gets closingSnapshot and must go on as in one piece. Passing the agreed change again must not do it twice.
// $10,000 at 12%, 12 months from 2026-01-01, 30/360, $888.49 on the 1st, every bill paid as asked.
// Run: node --test agreed-before-the-hand-off.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const DAILY = 'DAILY_SIMPLE_INTEREST', MONTHLY = 'MONTHLY_ON_BALANCE', AMORTIZED = 'AMORTIZED', MODELS = [DAILY, MONTHLY, AMORTIZED];
const HAND_OFF = '2026-03-27';
const usd = c => '$' + (c / 100).toLocaleString('en-US', { minimumFractionDigits: 2 });

function loan(billingModel, change, paid) {
  return {
    id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1000000, annualRatePct: 12, termMonths: 12, contractPaymentCents: 88849,
    billingModel, convention: 'THIRTY_360', roundingMode: 'ROUND_HALF_UP', allocationStrategy: 'FIFO',
    deposits: Object.entries({ '2026-02-01': 88849, '2026-03-01': 88849, ...paid }).map(([effectiveDate, amountCents]) => ({ id: effectiveDate, effectiveDate, amountCents })),
    changes: [{ id: 'agreed', effectiveDate: '2026-03-24', ...change }],
  };
}

function facts(input, day) {
  const r = tp.evaluateServicingLoan({ ...input, snapshotDate: day });
  const bill = d => usd(r.bills.find(b => b.dueDate === d)?.totalDueCents ?? 0);
  return {
    payoff: usd(r.summary.payoffQuoteCents), pastDue: usd(r.summary.totalPastDueCents), daysLate: r.highlights.daysPastDue,
    april: bill('2026-04-01'), may: bill('2026-05-01'), june: bill('2026-06-01'),
    lastPayment: `${r.summary.projectedPayoffDate} ${usd(r.summary.projectedFinalPaymentCents)}`,
  };
}

// `known` are numbers worked out by hand. The one-piece loan has them, the loan in two parts must have them too.
function same(input, day, known) {
  const one = facts(input, day);
  for (const [key, value] of Object.entries(known)) assert.equal(one[key], value, `one piece, ${key}`);
  const opening = tp.evaluateServicingLoan({ ...input, snapshotDate: HAND_OFF }).closingSnapshot;
  const { contractPaymentCents, ...rest } = input; // the snapshot carries the payment (regularPaymentCents)
  const second = { ...rest, startDate: HAND_OFF, opening, deposits: input.deposits.filter(d => d.effectiveDate > HAND_OFF) };
  assert.deepEqual(facts({ ...second, changes: [] }, day), one, `seen ${day}, second part from the snapshot`);
  assert.deepEqual(facts(second, day), one, `seen ${day}, the agreed change passed again`);
}

const PAID = { '2026-04-01': 88849, '2026-05-01': 88849 };
const skip = (dueDate, interest) => ({ type: 'SKIP', dueDate, interest });

for (const model of MODELS) {
  test(`${model}: April is skipped, its interest is due at the end`, () => {
    const l = loan(model, skip('2026-04-01', 'AT_END'), { '2026-05-01': 88849 });
    // on the day of the hand-off: $8,415.14 and 26 days of interest
    same(l, HAND_OFF, { payoff: '$8,488.07', lastPayment: '2027-02-01 $972.62' });
    // $7,610.80 and 19 days ($48.20), and the $84.15 of the skipped month
    same(l, '2026-05-20', { payoff: '$7,743.15', pastDue: '$0.00', april: '$0.00', lastPayment: '2027-02-01 $972.62' });
  });

  test(`${model}: April is skipped, its interest is due with the May bill`, () => {
    // $888.49 and $84.15
    same(loan(model, skip('2026-04-01', 'NEXT_BILL'), { '2026-05-01': 97264 }), '2026-05-20', { pastDue: '$0.00', april: '$0.00', may: '$972.64', june: '$888.49' });
  });

  test(`${model}: April is skipped, its interest is waived`, () => {
    // $7,610.80 and 19 days
    same(loan(model, skip('2026-04-01', 'WAIVED'), { '2026-05-01': 88849 }), '2026-05-20', { payoff: '$7,659.00', pastDue: '$0.00', april: '$0.00', lastPayment: '2027-02-01 $888.47' });
  });

  test(`${model}: May is skipped, its interest is due at the end`, () => {
    // the last bill is $888.47 and the $76.11 of the skipped month
    same(loan(model, skip('2026-05-01', 'AT_END'), { '2026-04-01': 88849 }), '2026-05-20', { pastDue: '$0.00', may: '$0.00', lastPayment: '2027-02-01 $964.58' });
  });

  test(`${model}: $600.00 instead of $888.49 for April, May and June`, () => {
    const l = loan(model, { type: 'PAYMENT', paymentCents: 60000, firstDueDate: '2026-04-01', lastDueDate: '2026-06-01' }, { '2026-04-01': 60000, '2026-05-01': 60000 });
    same(l, '2026-05-20', { pastDue: '$0.00', april: '$600.00', may: '$600.00', june: '$600.00' });
  });

  test(`${model}: six more payments, the new payment starts in May`, () => {
    // $7,610.80 after the April bill, 15 payments at 1% a month: $548.92
    const l = loan(model, { type: 'TERM', addPayments: 6, payment: 'RECALCULATE', firstDueDate: '2026-05-01' }, { '2026-04-01': 88849, '2026-05-01': 54892 });
    same(l, '2026-05-20', { pastDue: '$0.00', april: '$888.49', may: '$548.92', june: '$548.92', lastPayment: '2027-07-01 $548.90' });
  });
}
