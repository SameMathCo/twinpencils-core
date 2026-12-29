// lateFeeRule charges late fees on bills that were paid in full on their due date.
// To judge a bill, the engine works the loan out once more without its late fees. That loan can ask for other amounts than the borrower was asked for,
// so a bill that was paid as listed looks unpaid there. A bill the borrower paid in full and on time must never get a late fee (rule L-2).
// $10,000.00 at 12% for 12 months from January 1, 2026, THIRTY_360, $888.49 a month, $25.00 for each bill that is unpaid after 10 days.
// February and March are paid on time, April on April 20: one late fee. From then on the borrower pays every listed bill in full on its due date.
// All loans made up.  Run:  node --test a-late-fee-needs-an-unpaid-bill.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const usd = (c) => `$${(c / 100).toFixed(2)}`;
const MODELS = ['DAILY_SIMPLE_INTEREST', 'MONTHLY_ON_BALANCE', 'AMORTIZED'];
const FLAT = { mode: 'FLAT_CENTS', flatCents: 2_500 }, OF_BILL = { mode: 'PERCENT_OF_INSTALLMENT', rateBps: 500 }, OF_UNPAID = { mode: 'PERCENT_OF_UNPAID', rateBps: 500 };
const pay = (...list) => list.map(([effectiveDate, amountCents]) => ({ id: `P${effectiveDate}`, effectiveDate, amountCents }));
const LOAN = (billingModel, calculation, changes = [], more = {}) => ({ id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 12, billingModel, convention: 'THIRTY_360',
  allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP', lateFeeRule: { graceDays: 10, calculation, applyToLoan: true }, deposits: pay(['2026-02-01', 88_849], ['2026-03-01', 88_849], ['2026-04-20', 88_849]),
  changes: changes.map((c, i) => ({ id: `C${i}`, ...c })), ...more });
/** The loan as it is known on `day`. */
const known = (loan, day) => ({ ...loan, snapshotDate: day, deposits: loan.deposits.filter((d) => d.effectiveDate <= day), changes: loan.changes.filter((c) => c.effectiveDate <= day) });
const run = (loan, day) => tp.evaluateServicingLoan(known(loan, day));
/** Late fees the rule finds, as text. */
const fees = (loan, day) => run(loan, day).lateFees.filter((f) => f.expectedFeeCents > 0).map((f) => `${f.dueDate}: ${usd(f.expectedFeeCents)} for ${usd(f.unpaidDueCents)}`);
/** From `from` on the borrower pays what is due as it is listed that day: overdue bills at once, each later bill on its due date. `skip` are due dates nothing is paid on. */
function payer(loan, from, skip = []) {
  let l = loan, day = from, last = from;
  for (let n = 0; day && n < 60; n += 1) {
    const bills = run(l, day).bills, due = skip.includes(day) ? 0 : bills.filter((b) => b.dueDate <= day).reduce((sum, b) => sum + b.remainingDueCents, 0);
    if (due) l = { ...l, deposits: [...l.deposits, { id: `N${day}`, effectiveDate: day, amountCents: due }] };
    last = day;
    day = [...bills.map((b) => b.dueDate), ...l.changes.map((c) => c.effectiveDate)].filter((d) => d > day).sort()[0];
  }
  return { loan: l, last, paid: l.deposits.reduce((sum, d) => sum + d.amountCents, 0) };
}
const later = (day, n) => new Date(Date.parse(day) + n * 86_400_000).toISOString().slice(0, 10);
function certified(loan, day) {
  const c = tp.certifyServicingLoan(known(loan, day));
  assert.equal(c.status, 'CERTIFIED', `${day}: ${c.invariants.filter((x) => !x.passed).map((x) => x.detail).join(' ')}`);
}
const APRIL = '2026-04-01: $25.00 for $888.49';
const term = (effectiveDate) => ({ type: 'TERM', effectiveDate, addPayments: 6, payment: 'RECALCULATE' }), rate = (effectiveDate, annualRatePct) => ({ type: 'RATE', effectiveDate, annualRatePct, payment: 'RECALCULATE' });

for (const [name, changes, paid] of [
  ['six more payments agreed on May 25 and again on June 10', [term('2026-05-25'), term('2026-06-10')], ['$11107.25', '$11101.57', '$11101.30']],
  ['six more payments agreed on May 25 and again on August 10', [term('2026-05-25'), term('2026-08-10')], ['$11076.89', '$11071.22', '$11070.94']],
  ['9% from May 25 and 6% from June 10', [rate('2026-05-25', 9), rate('2026-06-10', 6)], ['$10572.99', '$10581.88', '$10567.48']],
]) MODELS.forEach((model, i) => test(`${model}, ${name}: April's late fee is the only one, and paying the listed bills closes the loan`, () => {
  const p = payer(LOAN(model, FLAT, changes), '2026-05-01'), end = later(p.last, 20);
  assert.deepEqual(fees(p.loan, end), [APRIL]);
  assert.equal(usd(p.paid), paid[i]);
  assert.equal(usd(run(p.loan, end).summary.payoffQuoteCents), '$0.00'); certified(p.loan, end);
}));

for (const [name, calculation] of [['$25.00', FLAT], ['5% of the bill', OF_BILL], ['5% of what is unpaid', OF_UNPAID]]) test(`DAILY_SIMPLE_INTEREST, May missed too, on May 15 all interest is added to the principal and $824.41 paid: no late fee (${name}) for a later bill`, () => {
  const loan = LOAN('DAILY_SIMPLE_INTEREST', calculation, [{ type: 'ADD_TO_PRINCIPAL', effectiveDate: '2026-05-15', interestCents: 'ALL' }]), p = payer(loan, '2026-05-15');
  for (const day of ['2026-05-15', '2026-06-12', '2026-07-12', '2026-12-12', '2027-01-20']) {
    assert.deepEqual(fees(p.loan, day).map((f) => f.slice(0, 10)), ['2026-04-01', '2026-05-01'], day); certified(p.loan, day);
  }
  assert.equal(usd(run(p.loan, '2027-01-20').summary.payoffQuoteCents), '$0.00');
});

test('DAILY_SIMPLE_INTEREST, ACTUAL_365, $1,000.00 for 4 months, interest added to the principal and five more payments agreed: the $51.47 paid on November 19 is all of that bill', () => {
  const loan = { ...LOAN('DAILY_SIMPLE_INTEREST', OF_UNPAID, [{ type: 'ADD_TO_PRINCIPAL', effectiveDate: '2025-10-12', interestCents: 'ALL' }, { type: 'TERM', effectiveDate: '2025-11-04', addPayments: 5, payment: 'RECALCULATE' }]),
    startDate: '2025-07-19', principalCents: 100_000, termMonths: 4, convention: 'ACTUAL_365', lateFeeRule: { graceDays: 5, calculation: OF_UNPAID, applyToLoan: true }, deposits: pay(['2025-09-19', 25_636], ['2025-10-19', 25_636], ['2025-11-02', 25_636]) };
  const p = payer(loan, '2025-11-19');
  assert.equal(usd(p.loan.deposits.find((d) => d.effectiveDate === '2025-11-19').amountCents), '$51.47');
  assert.deepEqual(fees(p.loan, '2026-05-10').map((f) => f.slice(0, 10)), ['2025-08-19', '2025-09-19', '2025-10-19']);
  assert.equal(usd(run(p.loan, '2026-05-10').summary.payoffQuoteCents), '$0.00');
});

const KINDS = { TERM: (on) => term(on), RATE: (on) => rate(on, 9), ADD_TO_PRINCIPAL: (on) => ({ type: 'ADD_TO_PRINCIPAL', effectiveDate: on, interestCents: 'ALL' }), FORGIVE: (on) => ({ type: 'FORGIVE', effectiveDate: on, principalCents: 50_000 }) };
for (const model of MODELS) for (const [name, calculation] of [['$25.00', FLAT], ['5% of the bill', OF_BILL]]) test(`${model}, ${name}, two agreements out of ${Object.keys(KINDS).join(', ')}: whoever pays every listed bill on its due date gets no other late fee`, () => {
  const wrong = [];
  for (const [a, first] of Object.entries(KINDS)) for (const [b, second] of Object.entries(KINDS)) for (const on of ['2026-06-10', '2026-08-10']) {
    const p = payer(LOAN(model, calculation, [first('2026-05-25'), second(on)]), '2026-05-01'), more = fees(p.loan, later(p.last, 20)).slice(1);
    if (more.length) wrong.push(`${a} on May 25, ${b} on ${on}: ${more.length} more, the first one ${more[0]}`);
  }
  assert.deepEqual(wrong, []);
});

// These pass on 0.24.0 already and have to stay as they are.
for (const model of MODELS) test(`${model}: a bill that isn't paid still gets its late fee after two agreements`, () => {
  const p = payer(LOAN(model, FLAT, [term('2026-05-25'), term('2026-06-10')]), '2026-05-01', ['2026-07-01']), list = fees(p.loan, '2026-07-20');
  assert.equal(list.length, 2); assert.match(list[1], /^2026-07-01: \$25\.00 for \$/);
});
for (const model of MODELS) test(`${model}: a full payment on time that pays an older late fee first gets no late fee`, () => {
  const loan = LOAN(model, FLAT, [], { deposits: pay(['2026-02-01', 88_849], ['2026-03-01', 88_849], ['2026-04-20', 88_849], ['2026-05-01', 88_849], ['2026-06-01', 88_849]) });
  assert.deepEqual(fees(loan, '2026-06-20'), [APRIL]);
});
for (const model of MODELS) test(`${model}: a payment that is $10.00 short gets a late fee for the $10.00`, () => {
  const loan = LOAN(model, FLAT, [], { deposits: pay(['2026-02-01', 88_849], ['2026-03-01', 88_849], ['2026-04-20', 88_849], ['2026-05-01', 87_849]) });
  assert.deepEqual(fees(loan, '2026-05-20'), [APRIL, '2026-05-01: $25.00 for $10.00']);
});
