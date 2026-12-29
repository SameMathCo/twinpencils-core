// AMORTIZED: a loan handed over while money is paid ahead, then a change that is agreed after the hand-over.
//
// $10,000.00 at 12% for 12 months from 2026-01-01, AMORTIZED, THIRTY_360, FIFO, ROUND_HALF_UP.
// The bills of February to June ($888.49 each) are paid on their due dates. On June 21 the borrower pays
// $1,421.58: the bill of July 1 and 60% of the bill of August 1. The loan is handed over on June 22
// (closingSnapshot -> opening). On June 25 a change is agreed that nobody knew of on June 22, so only the
// next run gets it. One run, which has everything, has to owe the same as the next run on every day.
//
// All loans made up.  Run:  node --test a-change-after-a-hand-over-with-money-paid-ahead.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';

await tp.init();

const usd = (cents) => (cents / 100).toFixed(2);
const clone = (x) => JSON.parse(JSON.stringify(x));
const HANDED_OVER = '2026-06-22';
const AGREED = '2026-06-25';
const LOAN = (more = {}) => ({
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1000000, annualRatePct: 12, termMonths: 12,
  billingModel: 'AMORTIZED', convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', ...more,
});
const paid = (june21) => [
  ...['02', '03', '04', '05', '06'].map((m, i) => ({ id: `P${i}`, effectiveDate: `2026-${m}-01`, amountCents: 88849 })),
  { id: 'E', effectiveDate: '2026-06-21', amountCents: june21 },
];
const run = (loan, snapshotDate) => tp.evaluateServicingLoan({ ...loan, snapshotDate });
const owed = (loan, day) => run(loan, day).summary.payoffQuoteCents;
const certified = (loan, day) => tp.certifyServicingLoan({ ...loan, snapshotDate: day }).status;
// later: { changes, balanceModifications } agreed after the hand-over. One run gets them, and so does the next run.
const pair = ({ june21 = 142158, later = {}, more = {} } = {}) => {
  const before = LOAN({ deposits: paid(june21), ...more });
  const opening = clone(run(before, HANDED_OVER).closingSnapshot);
  const after = { changes: (later.changes ?? []).map((c) => ({ effectiveDate: AGREED, ...c })), balanceModifications: later.balanceModifications ?? [] };
  return {
    one: { ...before, ...after },
    next: {
      ...before, ...after, startDate: HANDED_OVER, opening, principalCents: opening.principalCents, termMonths: opening.paymentsLeft,
      contractPaymentCents: opening.regularPaymentCents, deposits: [],
    },
  };
};
const owedOn = (loan, days) => days.map((d) => usd(owed(loan, d)));
const DAYS = [AGREED, '2026-07-01', '2026-08-01'];
// Paying every listed bill on its due date until nothing is left.
const paysToTheEnd = (loan) => {
  let deposits = [...(loan.deposits ?? [])], sum = 0;
  for (let k = 0; k < 30; k++) {
    const day = deposits.length ? deposits.at(-1).effectiveDate : loan.startDate;
    const r = run({ ...loan, deposits }, day > AGREED ? day : AGREED);
    const open = r.bills.find((b) => b.remainingDueCents > 0);
    if (!open) break;
    const cents = r.bills.filter((b) => b.dueDate === open.dueDate).reduce((s, b) => s + b.remainingDueCents, 0);
    deposits = [...deposits, { id: `N${k}`, effectiveDate: open.dueDate, amountCents: cents }];
    sum += cents;
  }
  return usd(sum);
};

const RATE = { id: 'R', type: 'RATE', annualRatePct: 6, payment: 'KEEP' };

test('RATE 6% agreed on June 25: the next run owes what one run owes', () => {
  const { one, next } = pair({ later: { changes: [RATE] } });
  assert.deepEqual(owedOn(one, DAYS), ['4604.15', '4610.13', '4635.85']);
  assert.deepEqual(owedOn(next, DAYS), owedOn(one, DAYS));
  assert.equal(paysToTheEnd(next), paysToTheEnd(one));
});

test('MODIFY into 8 payments at 6% from August 1: the same plan in both runs', () => {
  const MODIFY = { id: 'M', type: 'MODIFY', firstDueDate: '2026-08-01', payments: 8, annualRatePct: 6, pastDueBills: 'KEEP', unpaidInterest: 'KEEP' };
  const { one, next } = pair({ later: { changes: [MODIFY] } });
  const plan = (l) => run(l, AGREED).bills.filter((b) => b.dueDate >= '2026-08-01' && b.totalDueCents > 0).map((b) => usd(b.totalDueCents));
  assert.deepEqual(owedOn(one, DAYS), ['4604.15', '4608.75', '4631.77']);
  assert.deepEqual(owedOn(next, DAYS), owedOn(one, DAYS));
  assert.deepEqual(plan(next), plan(one));
});

test('the due date of August 1 moved to August 10, agreed on June 25', () => {
  const { one, next } = pair({ later: { changes: [{ id: 'D', type: 'DUE_DATE', dueDate: '2026-08-01', newDueDate: '2026-08-10' }] } });
  assert.deepEqual(owedOn(one, DAYS), ['4604.15', '4616.11', '4667.60']);
  assert.deepEqual(owedOn(next, DAYS), owedOn(one, DAYS));
});

test('the bill of August 1 skipped, its interest on the next payments', () => {
  const { one, next } = pair({ later: { changes: [{ id: 'S', type: 'SKIP', dueDate: '2026-08-01', interest: 'NEXT_PAYMENTS' }] } });
  assert.deepEqual(owedOn(one, DAYS), ['4604.15', '4616.11', '4667.60']);
  assert.deepEqual(owedOn(next, DAYS), owedOn(one, DAYS));
});

test('payments every two weeks from August 1', () => {
  const { one, next } = pair({ later: { changes: [{ id: 'F', type: 'FREQUENCY', paymentFrequency: 'BI_WEEKLY', firstDueDate: '2026-08-01' }] } });
  assert.deepEqual(owedOn(one, DAYS), ['4604.15', '4613.26', '4658.83']);
  assert.deepEqual(owedOn(next, DAYS), owedOn(one, DAYS));
});

test('$3,000.00 lent, written down, set aside or forgiven on June 25, with an agreed payment of $888.49', () => {
  const more = { contractPaymentCents: 88849 };
  const kinds = {
    advance: { balanceModifications: [{ id: 'B', effectiveDate: AGREED, amountCents: 300000 }] },
    'write-down': { balanceModifications: [{ id: 'B', effectiveDate: AGREED, amountCents: -300000 }] },
    SET_ASIDE: { changes: [{ id: 'C', type: 'SET_ASIDE', principalCents: 300000 }] },
    FORGIVE: { changes: [{ id: 'C', type: 'FORGIVE', principalCents: 300000 }] },
  };
  const august = { advance: '7703.66', 'write-down': '1631.54', SET_ASIDE: '4631.54', FORGIVE: '1631.54' };
  for (const [kind, later] of Object.entries(kinds)) {
    const { one, next } = pair({ later, more });
    assert.equal(usd(owed(one, '2026-08-01')), august[kind], kind);
    const days = ['2026-06-28', '2026-07-15', '2026-08-01', '2026-09-01'];
    assert.deepEqual(owedOn(next, days), owedOn(one, days), kind);
  }
});

test('paid off three days after the hand-over: the next run is certified', () => {
  const { next } = pair({ june21: 88849, later: {} });
  const payoff = owed(next, AGREED);
  assert.equal(usd(payoff), '5137.24');
  const off = { ...next, deposits: [{ id: 'X', effectiveDate: AGREED, amountCents: payoff }] };
  assert.equal(usd(owed(off, AGREED)), '0.00');
  assert.equal(certified(off, AGREED), 'CERTIFIED');
});

test('a small grid: three amounts paid on June 21, five kinds of change, every day the same', () => {
  const plus9 = (d) => new Date(Date.parse(d) + 9 * 864e5).toISOString().slice(0, 10);
  // The first bill that is not paid in full: August 1, or September 1 after $2,000.00.
  const changesFor = (due) => ({
    RATE: [RATE],
    'RATE until Oct 1': [{ ...RATE, until: '2026-10-01' }],
    MODIFY: [{ id: 'M', type: 'MODIFY', firstDueDate: '2026-08-01', payments: 8, annualRatePct: 6, pastDueBills: 'KEEP', unpaidInterest: 'KEEP' }],
    DUE_DATE: [{ id: 'D', type: 'DUE_DATE', dueDate: due, newDueDate: plus9(due) }],
    SKIP: [{ id: 'S', type: 'SKIP', dueDate: due, interest: 'NEXT_PAYMENTS' }],
  });
  const wrong = [];
  for (const june21 of [88849, 142158, 200000]) {
    const due = run(LOAN({ deposits: paid(june21) }), HANDED_OVER).closingSnapshot.nextDueDate;
    for (const [kind, list] of Object.entries(changesFor(due))) {
      const { one, next } = pair({ june21, later: { changes: list } });
      for (const d of ['2026-06-25', '2026-07-01', '2026-07-20', '2026-08-01', '2026-11-01', '2027-01-01']) {
        const a = usd(owed(one, d)), b = usd(owed(next, d));
        if (a !== b) wrong.push(`$${usd(june21)}, ${kind}, ${d}: one run ${a}, next run ${b}`);
      }
    }
  }
  assert.deepEqual(wrong, []);
});

// These pass on 0.24.0 already and have to stay as they are.

test('no change after the hand-over: both runs agree', () => {
  const { one, next } = pair();
  const days = [AGREED, '2026-07-01', '2026-08-01', '2026-12-01'];
  assert.deepEqual(owedOn(next, days), owedOn(one, days));
});

test('a change that the first run already knew goes over in pendingChanges: both runs agree', () => {
  const before = LOAN({ deposits: paid(142158), changes: [{ ...RATE, effectiveDate: AGREED }] });
  const opening = clone(run(before, HANDED_OVER).closingSnapshot);
  const next = {
    ...before, startDate: HANDED_OVER, opening, principalCents: opening.principalCents, termMonths: opening.paymentsLeft,
    contractPaymentCents: opening.regularPaymentCents, deposits: [], changes: before.changes.filter((c) => c.effectiveDate > HANDED_OVER),
  };
  assert.deepEqual(owedOn(next, DAYS), owedOn(before, DAYS));
});

test('the other two models agree with every change in the grid', () => {
  for (const billingModel of ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE']) {
    for (const list of [[RATE], [{ id: 'S', type: 'SKIP', dueDate: '2026-08-01', interest: 'NEXT_PAYMENTS' }]]) {
      const { one, next } = pair({ later: { changes: list }, more: { billingModel } });
      assert.deepEqual(owedOn(next, DAYS), owedOn(one, DAYS), billingModel);
    }
  }
});
