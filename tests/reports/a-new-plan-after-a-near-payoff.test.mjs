// AMORTIZED: a new plan (MODIFY) for what is left after a payment that nearly closed the loan.
//
// The loan: $10,000.00 at 12%, 12 months from Jan 1, 2026, THIRTY_360, agreed payment $888.49.
// Nothing is paid until July 15. Then $10,000.00 comes in: that pays all interest to that day and all but $504.17.
// From that day only the $504.17 bears interest, by the day: $0.17 a day.
// On July 20 lender and borrower agree on 6 level payments at 6%, the first one due on August 20.
//
// What has to come out is easy to check: the plan of a new loan of $504.17 made on July 15, with the same agreement.
//
// All loans made up.  Run:  node --test a-new-plan-after-a-near-payoff.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';

await tp.init();

const usd = (cents) => (cents / 100).toFixed(2);
const addDays = (day, n) => { const d = new Date(`${day}T00:00:00Z`); d.setUTCDate(d.getUTCDate() + n); return d.toISOString().slice(0, 10); };
const PAID_ON = '2026-07-15';

const LOAN = (more = {}) => ({
  id: 'NEARLY-CLOSED', name: 'Made-up loan', startDate: '2026-01-01', principalCents: 1000000, annualRatePct: 12, termMonths: 12,
  billingModel: 'AMORTIZED', convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP',
  deposits: [{ id: 'BIG', effectiveDate: PAID_ON, amountCents: 1000000 }], ...more,
});
const MODIFY = (effectiveDate, more = {}) => ({
  id: 'PLAN', type: 'MODIFY', effectiveDate, firstDueDate: '2026-08-20', payments: 6, annualRatePct: 6,
  unpaidInterest: 'KEEP', pastDueBills: 'KEEP', ...more,
});
const known = (loan, day) => ({ ...loan, deposits: loan.deposits.filter((d) => d.effectiveDate <= day), snapshotDate: day });
const run = (loan, day) => tp.evaluateServicingLoan(known(loan, day));
const owed = (loan, day) => usd(run(loan, day).summary.payoffQuoteCents);
const open = (loan, day) => run(loan, day).bills.filter((b) => b.remainingDueCents > 0);
const list = (loan, day) => open(loan, day).map((b) => usd(b.remainingDueCents));
const failed = (loan, day) => tp.certifyServicingLoan(known(loan, day)).invariants.filter((i) => !i.passed).map((i) => i.detail);
// Every bill of the list is paid on its due date: what is owed afterwards, and what is left over.
function afterTheList(loan, day) {
  const bills = open(loan, day);
  const deposits = [...loan.deposits, ...bills.map((b, n) => ({ id: `LIST-${n}`, effectiveDate: b.dueDate, amountCents: b.remainingDueCents }))];
  const s = run({ ...loan, deposits }, bills.at(-1).dueDate).summary;
  return [usd(s.payoffQuoteCents), usd(s.unallocatedOverpaymentCents)];
}

const PLAN = LOAN({ changes: [MODIFY('2026-07-20')] });

test('the starting point: $504.17 is left on July 15 and $505.01 is owed on July 20', () => {
  assert.equal(owed(LOAN(), PAID_ON), '504.17');
  assert.equal(owed(LOAN(), '2026-07-20'), '505.01');
});

test('July 20: the six payments of the new plan are level', () => {
  assert.equal(owed(PLAN, '2026-07-20'), '505.01');
  assert.deepEqual(list(PLAN, '2026-07-20'), ['85.65', '85.65', '85.65', '85.65', '85.65', '85.63']);
});

test('July 20: they are the payments of a new loan of $504.17 with the same agreement', () => {
  const fresh = LOAN({ startDate: PAID_ON, principalCents: 50417, deposits: [], changes: [MODIFY('2026-07-20')] });
  assert.deepEqual(list(PLAN, '2026-07-20'), list(fresh, '2026-07-20'));
});

test('July 20: paying them closes the loan, and the result is certified', () => {
  assert.deepEqual(afterTheList(PLAN, '2026-07-20'), ['0.00', '0.00']);
  assert.deepEqual(failed(PLAN, '2026-07-20'), []);
});

test('the agreement on the very day of the payment: level too', () => {
  const loan = LOAN({ changes: [MODIFY(PAID_ON)] });
  assert.deepEqual(list(loan, PAID_ON), ['85.58', '85.58', '85.58', '85.58', '85.58', '85.56']);
  assert.deepEqual(failed(loan, PAID_ON), []);
});

test('$100.00 set aside in the agreement: the borrower does not owe it twice', () => {
  const loan = LOAN({ changes: [MODIFY('2026-07-20', { setAsideCents: 10000 })] });
  assert.equal(owed(loan, '2026-07-20'), '505.01');
  assert.equal(usd(run(loan, '2026-07-20').summary.setAsideCents), '100.00');
  assert.equal(owed(loan, '2026-08-20'), '507.03'); // $505.01 and one month at 6% on the $404.17 that still bears interest
});

test('$100.00 set aside: five level payments, and the last one asks for $100.00 more', () => {
  const loan = LOAN({ changes: [MODIFY('2026-07-20', { setAsideCents: 10000 })] });
  const bills = open(loan, '2026-07-20').map((b) => b.remainingDueCents);
  assert.equal(bills.length, 6);
  assert.equal(new Set(bills.slice(0, 5)).size, 1);
  assert.ok(Math.abs(bills[5] - bills[0] - 10000) <= 6, bills.map(usd).join(' '));
  assert.deepEqual(afterTheList(loan, '2026-07-20'), ['0.00', '0.00']);
});

test('unpaid interest is forgiven: the $0.84 since July 15 is no longer owed', () => {
  const loan = LOAN({ changes: [MODIFY('2026-07-20', { unpaidInterest: 'FORGIVE' })] });
  assert.equal(owed(loan, '2026-07-20'), '504.17');
  assert.equal(usd(run(loan, '2026-07-20').summary.totalForgivenCents), '0.84');
  assert.deepEqual(failed(loan, '2026-07-20'), []);
});

test('unpaid interest is added to principal: what is owed stays the same, the payments are level', () => {
  const loan = LOAN({ changes: [MODIFY('2026-07-20', { unpaidInterest: 'ADD_TO_PRINCIPAL' })] });
  assert.equal(owed(loan, '2026-07-20'), '505.01');
  const bills = open(loan, '2026-07-20').map((b) => b.remainingDueCents);
  assert.ok(Math.max(...bills) - Math.min(...bills) <= 6, bills.map(usd).join(' '));
  assert.deepEqual(failed(loan, '2026-07-20'), []);
});

test('August 10, after the bill of August 1 was missed, and past-due bills are cleared: level payments', () => {
  const loan = LOAN({ changes: [MODIFY('2026-08-10', { firstDueDate: '2026-09-01', pastDueBills: 'CLEAR' })] });
  assert.equal(owed(loan, '2026-08-10'), '508.37');
  assert.deepEqual(list(loan, '2026-08-10'), ['86.09', '86.09', '86.09', '86.09', '86.09', '86.06']);
  assert.deepEqual(failed(loan, '2026-08-10'), []);
});

test('August 10, past-due bills are kept and $100.00 is set aside: past due is what is owed, not $100.00 more', () => {
  const loan = LOAN({ changes: [MODIFY('2026-08-10', { firstDueDate: '2026-09-01', setAsideCents: 10000 })] });
  const s = run(loan, '2026-08-10').summary;
  assert.deepEqual([usd(s.payoffQuoteCents), usd(s.totalPastDueCents)], ['508.37', '508.37']);
});

test('the first two payments of the plan are missed: what is owed grows by the day, and the result is certified', () => {
  assert.equal(usd(run(PLAN, '2026-09-25').summary.totalPastDueCents), '171.30');
  assert.deepEqual(failed(PLAN, '2026-09-25'), []);
});

// A second agreement replaces the first one: three payments from September on.
const SECOND = (effectiveDate, more = {}) => ({ ...MODIFY(effectiveDate, { firstDueDate: '2026-09-05', payments: 3, ...more }), id: 'PLAN-2' });
const beside = (loan, day) => { // the same loan as a new loan of $504.17 from July 15
  const fresh = LOAN({ startDate: PAID_ON, principalCents: 50417, deposits: loan.deposits.filter((d) => d.id !== 'BIG'), changes: loan.changes });
  return [[owed(loan, day), ...list(loan, day)], [owed(fresh, day), ...list(fresh, day)]];
};

test('a second agreement on August 5: three level payments, the interest is not counted twice', () => {
  const loan = LOAN({ changes: [MODIFY('2026-07-20'), SECOND('2026-08-05')] });
  assert.equal(owed(loan, '2026-08-05'), '506.27');
  assert.deepEqual(list(loan, '2026-08-05'), ['170.44', '170.44', '170.45']);
  assert.deepEqual(...beside(loan, '2026-08-05'));
  assert.deepEqual(failed(loan, '2026-08-05'), []);
});

test('a second agreement when the first one set $100.00 aside', () => {
  const loan = LOAN({ changes: [MODIFY('2026-07-20', { setAsideCents: 10000 }), SECOND('2026-08-05')] });
  assert.equal(owed(loan, '2026-08-05'), '506.02');
  assert.deepEqual(list(loan, '2026-08-05'), ['136.69', '136.69', '236.70']);
  assert.deepEqual(...beside(loan, '2026-08-05'));
  assert.deepEqual(failed(loan, '2026-08-05'), []);
});

test('a second agreement on August 25, after the first payment of the plan was paid on time', () => {
  const loan = LOAN({ changes: [MODIFY('2026-07-20'), SECOND('2026-08-25', { firstDueDate: '2026-09-20' })] });
  loan.deposits.push({ id: 'ON-TIME', effectiveDate: '2026-08-20', amountCents: 8565 });
  assert.equal(owed(loan, '2026-08-25'), '422.23');
  assert.deepEqual(list(loan, '2026-08-25'), ['142.04', '142.04', '142.03']);
  assert.deepEqual(...beside(loan, '2026-08-25'));
  assert.deepEqual(failed(loan, '2026-08-25'), []);
});

test('the loan was paid off in full five days before, in two payments on one day: $0.00 is owed, and that is certified', () => {
  const months = ['02', '03', '04', '05', '06', '07'].map((m) => ({ id: `ON-TIME-${m}`, effectiveDate: `2026-${m}-01`, amountCents: 88849 }));
  const rest = run(LOAN({ deposits: months }), PAID_ON).summary.payoffQuoteCents;
  const loan = LOAN({ deposits: [...months, { id: 'ONE', effectiveDate: PAID_ON, amountCents: 88849 }, { id: 'TWO', effectiveDate: PAID_ON, amountCents: rest - 88849 }], changes: [MODIFY('2026-07-20')] });
  assert.equal(owed(loan, '2026-07-20'), '0.00');
  assert.deepEqual(open(loan, '2026-07-20'), []);
  assert.deepEqual(failed(loan, '2026-07-20'), []);
});

// A grid: how much is left, the day of the agreement, and every option, each next to a new loan of the amount that is left.
const LEFT = [[1000000, 50417], [1020000, 30417], [1040000, 10417]];
const OPTIONS = [];
for (const unpaidInterest of ['KEEP', 'ADD_TO_PRINCIPAL', 'FORGIVE']) for (const setAsideCents of [0, 5000]) for (const payments of [1, 3, 6]) OPTIONS.push({ unpaidInterest, setAsideCents, payments, pastDueBills: 'CLEAR' });
for (const wait of [0, 1, 5, 12, 30]) {
  const day = addDays(PAID_ON, wait);
  test(`the agreement ${wait} days after the payment: ${LEFT.length * OPTIONS.length} plans are those of a new loan`, () => {
    const wrong = [];
    for (const [paid, left] of LEFT) for (const { setAsideCents, ...options } of OPTIONS) {
      const changes = [MODIFY(day, { firstDueDate: addDays(day, 31), ...options, ...(setAsideCents ? { setAsideCents } : {}) })];
      const loan = LOAN({ deposits: [{ id: 'BIG', effectiveDate: PAID_ON, amountCents: paid }], changes });
      const fresh = LOAN({ startDate: PAID_ON, principalCents: left, deposits: [], changes });
      const both = [loan, fresh].map((x) => { const r = run(x, day); return [r.summary.payoffQuoteCents, r.summary.setAsideCents, ...r.bills.filter((b) => b.remainingDueCents > 0).map((b) => b.remainingDueCents)]; });
      if (both[0].length !== both[1].length || both[0].some((cents, i) => Math.abs(cents - both[1][i]) > 1)) wrong.push(`${usd(left)} left, ${JSON.stringify(options)}, set aside ${usd(setAsideCents)}: ${both.map((b) => b.map(usd).join(' ')).join(' instead of ')}`);
    }
    assert.equal(wrong.length, 0, `${wrong.length} plans are wrong, for example:\n${wrong.slice(0, 3).join('\n')}`);
  });
}

// These pass on 0.24.0 already and have to stay as they are.
test('an ordinary payment before the agreement: the plan stays as it is', () => {
  const loan = LOAN({ deposits: [{ id: 'PART', effectiveDate: PAID_ON, amountCents: 535000 }], changes: [MODIFY('2026-07-20', { firstDueDate: '2026-09-01' })] });
  assert.equal(owed(loan, '2026-07-20'), '5162.75');
  assert.deepEqual(list(loan, '2026-07-20'), ['877.16', '877.16', '877.16', '877.16', '877.16', '877.17']);
  assert.deepEqual(failed(loan, '2026-07-20'), []);
});

test('no payment at all before the agreement: the plan stays as it is, and it is certified', () => {
  const loan = LOAN({ deposits: [], changes: [MODIFY('2026-07-20', { firstDueDate: '2026-09-01', pastDueBills: 'CLEAR' })] });
  const bills = open(loan, '2026-07-20').map((b) => b.remainingDueCents);
  assert.equal(bills.length, 6);
  assert.ok(Math.max(...bills) - Math.min(...bills) <= 6, bills.map(usd).join(' '));
  assert.deepEqual(failed(loan, '2026-07-20'), []);
});

for (const [billingModel, left, before] of [['DAILY_SIMPLE_INTEREST', '646.67', '647.75'], ['MONTHLY_ON_BALANCE', '602.80', '603.80']]) {
  test(`${billingModel}: the same payment and agreement, with $100.00 set aside`, () => {
    const loan = LOAN({ billingModel, changes: [MODIFY('2026-07-20', { firstDueDate: '2026-09-01', setAsideCents: 10000 })] });
    assert.equal(owed(LOAN({ billingModel }), PAID_ON), left);
    assert.equal(owed(loan, '2026-07-20'), before);
    const bills = open(loan, '2026-07-20').map((b) => b.remainingDueCents);
    assert.equal(new Set(bills.slice(0, 5)).size, 1);
    assert.deepEqual(failed(loan, '2026-07-20'), []);
  });
}
