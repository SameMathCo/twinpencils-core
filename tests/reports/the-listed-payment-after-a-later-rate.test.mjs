// The bills after a rate that starts or ends later: what is listed today against what is really asked once the rate changes.
// The borrower pays every bill as it is listed, so both have to be the same.
//
// $10,000.00 at 12% for 12 months from 2026-01-01, DAILY_SIMPLE_INTEREST, THIRTY_360, FIFO, ROUND_HALF_UP. The contract sets the rate
// to 6% from April 11 on (rateOverrides, plannedAtOrigination). February and March are paid late, both on March 15.
//
// All loans made up.  Run:  node --test the-listed-payment-after-a-later-rate.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';

await tp.init();

const usd = (cents) => (cents / 100).toFixed(2);
const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE'];
const LOAN = (billingModel, more = {}) => ({
  id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel,
  convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', ...more,
});
const PLANNED = { rateOverrides: [{ effectiveDate: '2026-04-11', annualRatePct: 6, plannedAtOrigination: true }] };
const TEMPORARY = { changes: [{ id: 'R', type: 'RATE', effectiveDate: '2026-02-10', until: '2026-07-01', annualRatePct: 6, payment: 'RECALCULATE' }] };
const run = (loan, paid, snapshotDate) => tp.evaluateServicingLoan({ ...loan, deposits: paid.map(([effectiveDate, amountCents], i) => ({ id: `P${i}`, effectiveDate, amountCents })), snapshotDate });
const due = (r, day) => r.bills.filter((b) => b.dueDate <= day).reduce((s, b) => s + b.remainingDueCents, 0);

/** The borrower has paid `paid`, then pays what is due on `look` and every listed bill on its due date. -> bills due after `change`: as listed on `look`, and as asked once the change has come */
function listedAndReal(loan, paid, look, change) {
  const payments = [...paid], now = due(run(loan, payments, look), look);
  if (now > 0) payments.push([look, now]);
  const list = run(loan, payments, look).bills;
  for (const b of list) if (b.dueDate > look && b.dueDate <= change && b.remainingDueCents > 0) payments.push([b.dueDate, b.remainingDueCents]);
  const after = (bills) => bills.filter((b) => b.dueDate > change && b.totalDueCents > 0).map((b) => usd(b.totalDueCents));
  return [after(list), after(run(loan, payments, change).bills)];
}

test('February and March paid on March 15: from May on $870.14 a month, by hand', () => {
  // March 15: 74 days of interest, 246.67, so 1,776.98 leave 8,469.69. April 1: 16 days, 45.17, leaves 7,626.37.
  // May 1 asks for 10 days at 12% and 20 days at 6%. Nine equal payments, eight of them after a month at 0.5%.
  const left = 7_626.37;
  const first = left * (0.12 * 10 + 0.06 * 20) / 360;
  assert.equal(((left + first) / (1 + (1 - 1.005 ** -8) / 0.005)).toFixed(2), '870.14');
  const [listed] = listedAndReal(LOAN('DAILY_SIMPLE_INTEREST', PLANNED), [], '2026-03-15', '2026-04-11');
  assert.equal(listed[0], '870.14');
  assert.ok(Math.abs(Number(listed.at(-1)) - 870.14) < 0.1, `listed: ${listed.join(' ')}`);
});

test('a planned rate and the end of a temporary one: what is listed is what comes', () => {
  for (const model of MODELS) {
    for (const [name, terms, change] of [['planned', PLANNED, '2026-04-11'], ['temporary', TEMPORARY, '2026-07-01']]) {
      for (const [who, paid, look] of [
        ['pays late, on March 15', [], '2026-03-15'],
        ['pays late, on March 31', [], '2026-03-31'],
        ['$1,000.00 extra on March 15', [['2026-02-01', 88_849], ['2026-03-01', 88_849], ['2026-03-15', 100_000]], '2026-03-15'],
      ]) {
        const [listed, real] = listedAndReal(LOAN(model, terms), paid, look, change);
        assert.deepEqual(listed, real, `${model}, ${name} rate, ${who}`);
      }
    }
  }
});

test('a borrower who pays every listed bill to the cent owes nothing at the end, and pays no late fee', () => {
  const lateFeeRule = { graceDays: 10, calculation: { mode: 'FLAT_CENTS', flatCents: 1_500 }, applyToLoan: true };
  const loan = LOAN('DAILY_SIMPLE_INTEREST', { startDate: '2025-11-01', lateFeeRule, rateOverrides: [{ effectiveDate: '2026-02-11', annualRatePct: 6, plannedAtOrigination: true }] });
  const list = run(loan, [], '2026-01-15').bills; // what the borrower sees on January 15, before paying the two late bills
  const paid = [['2026-01-15', due({ bills: list }, '2026-01-15')]];
  const fees = (r) => r.feeLedger.length;
  const before = fees(run(loan, paid, '2026-01-15'));
  for (const b of list) if (b.dueDate > '2026-01-15' && b.remainingDueCents > 0) paid.push([b.dueDate, b.remainingDueCents]);
  const end = run(loan, paid, '2026-11-01');
  assert.equal(usd(end.summary.payoffQuoteCents), '0.00', `late fees: ${fees(end)}, ${before} of them from before`);
  assert.equal(fees(end), before);
});

test('money that already pays part of a later bill', () => {
  const change = { id: 'R', type: 'RATE', effectiveDate: '2026-02-02', until: '2026-05-01', annualRatePct: 6, payment: 'RECALCULATE' };
  for (const model of MODELS) {
    const loan = LOAN(model, { startDate: '2025-11-01', principalCents: 2_790_000, termMonths: 9, changes: [change] });
    const [listed, real] = listedAndReal(loan, [['2025-12-01', 320_000], ['2026-01-01', 320_000], ['2026-02-01', 320_000], ['2026-02-03', 355_392]], '2026-02-10', '2026-05-01');
    assert.deepEqual(listed, real, model);
  }
});

test('control: a borrower who pays on time', () => {
  for (const model of MODELS) {
    for (const [terms, change] of [[PLANNED, '2026-04-11'], [TEMPORARY, '2026-07-01']]) {
      const [listed, real] = listedAndReal(LOAN(model, terms), [['2026-02-01', 88_849]], '2026-03-01', change);
      assert.deepEqual(listed, real, model);
    }
  }
});

test('control: AMORTIZED', () => {
  for (const look of ['2026-03-15', '2026-03-31']) {
    const [listed, real] = listedAndReal(LOAN('AMORTIZED', PLANNED), [], look, '2026-04-11');
    assert.deepEqual(listed, real, look);
  }
});
