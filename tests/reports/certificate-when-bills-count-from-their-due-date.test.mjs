// certifyServicingLoan must accept a right answer. Three places where it does not: the interest floor after the last due date, a principal payment on the last due date
// (both only with MONTHLY_ON_BALANCE and regularPaymentsCountFrom: 'DUE_DATE'), and interest-only loans with money paid ahead, where the report itself says
// a wrong billRemainingAfterCents (all three billing models, and with 'RECEIVED' too).
// $10,000.00 at 12% from January 1, 2026, 3 payments, THIRTY_360, FIFO, ROUND_HALF_UP, unless a test says otherwise. All loans made up.
// Run:  node --test certificate-when-bills-count-from-their-due-date.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const LOAN = { id: 'L', name: 'L', startDate: '2026-01-01', principalCents: 1_000_000, annualRatePct: 12, termMonths: 3, billingModel: 'MONTHLY_ON_BALANCE', regularPaymentsCountFrom: 'DUE_DATE',
  convention: 'THIRTY_360', allocationStrategy: 'FIFO', roundingMode: 'ROUND_HALF_UP' };
const upTo = (day, deposits) => deposits.filter((d) => d.effectiveDate <= day);
const see = (loan, snapshotDate, deposits) => tp.evaluateServicingLoan({ ...loan, snapshotDate, deposits: upTo(snapshotDate, deposits) });
const interest = (r) => r.summary.totalPaidInterestCents + r.summary.accruedInterestToSnapshotCents;
const whyNot = (loan, snapshotDate, deposits) => tp.certifyServicingLoan({ ...loan, snapshotDate, deposits: upTo(snapshotDate, deposits) }).invariants.filter((x) => !x.passed).map((x) => x.detail).join(' ');
const toPrincipal = (effectiveDate, amountCents) => ({ id: `E${effectiveDate}`, effectiveDate, amountCents, applyTo: ['PRINCIPAL'] });
const add = (day, n) => new Date(Date.parse(day) + n * 864e5).toISOString().slice(0, 10);

test('$2,000.00 to principal on February 20, seen April 11: $187.14 of interest is right (fails on 0.25.0)', () => {
  // January $100.00 on $10,000.00. The February bill of $3,400.22 bills $3,300.22 of principal and the $2,000.00 goes off: $47.00 on $4,699.78.
  // The March bill bills $3,353.22: $13.47 on $1,346.56. After the last due date interest runs on all principal: 10 days on $8,000.00 are $26.67
  const paid = [toPrincipal('2026-02-20', 200_000)], r = see(LOAN, '2026-04-11', paid);
  assert.equal(interest(r), 10_000 + 4_700 + 1_347 + 2_667);
  assert.equal(r.summary.remainingPrincipalCents, 800_000);
  assert.equal(whyNot(LOAN, '2026-04-11', paid), '');
});

test('a payment to principal on the last due date, seen the day after (fails on 0.25.0)', () => {
  // $100.00 + $67.00 on $6,699.78 + $33.67 on $3,366.56 = $200.67, then one day on what is left
  for (const [cents, oneDay] of [[330_000, 223], [336_000, 221], [340_000, 220], [635_216, 122], [900_000, 33]]) {
    const paid = [toPrincipal('2026-04-01', cents)];
    assert.equal(interest(see(LOAN, '2026-04-02', paid)), 20_067 + oneDay);
    assert.equal(whyNot(LOAN, '2026-04-02', paid), '', `$${cents / 100} to principal`);
  }
});

// two interest-only months, then four payments
const IO = { ...LOAN, termMonths: 6, partialMonths: 'BY_DAYS', interestOnlyPeriods: 2 };
const { regularPaymentsCountFrom: _a, partialMonths: _b, ...PLAIN } = IO;
const MODELS = {
  'MONTHLY_ON_BALANCE, DUE_DATE': IO,
  'MONTHLY_ON_BALANCE, RECEIVED': { ...IO, regularPaymentsCountFrom: 'RECEIVED' },
  AMORTIZED: { ...PLAIN, billingModel: 'AMORTIZED' },
  DAILY_SIMPLE_INTEREST: { ...PLAIN, billingModel: 'DAILY_SIMPLE_INTEREST' },
};
const two = (d1, a1, d2, a2) => [{ id: 'P1', effectiveDate: d1, amountCents: a1 }, { id: 'P2', effectiveDate: d2, amountCents: a2 }];

// what the report says a bill still asked for right after each payment, against the bill less everything paid on it so far
function wrongAfter(r) {
  const paid = {}, wrong = [];
  for (const t of r.depositTraces) for (const a of t.billAllocations) {
    paid[a.billNo] = (paid[a.billNo] ?? 0) + a.allocatedInterestCents + a.allocatedPrincipalCents + a.allocatedFeesCents;
    const left = r.bills.find((b) => b.billNo === a.billNo).totalDueCents - paid[a.billNo];
    if (left !== a.billRemainingAfterCents) wrong.push(`bill ${a.billNo} after ${t.depositId}: ${a.billRemainingAfterCents} instead of ${left}`);
  }
  return wrong;
}

test('interest-only months, $500.00 on January 10, $200.00 on April 1: the April bill asks for $2,254.31, then $2,054.31 (fails on 0.25.0)', () => {
  // February's bill is January's interest, 9 days on $10,000.00 and 21 on $9,500.00: $96.50. March's is $95.00. So $308.50 of the $500.00 is for April's bill of $2,562.81
  const paid = two('2026-01-10', 50_000, '2026-04-01', 20_000), r = see(IO, '2026-04-02', paid);
  const april = r.depositTraces.map((t) => t.billAllocations.find((a) => a.billNo === 3).billRemainingAfterCents);
  assert.deepEqual(april, [256_281 - 30_850, 256_281 - 30_850 - 20_000]);
  assert.equal(whyNot(IO, '2026-04-02', paid), '');
});

test('interest-only months, money ahead and one more payment: no wrong amount and no refusal in any billing model (fails on 0.25.0)', () => {
  const wrong = {}, refused = {}, none = {};
  const days = [['2026-01-10', '2026-02-01'], ['2026-01-20', '2026-02-01'], ['2026-02-10', '2026-02-20'], ['2026-02-20', '2026-03-10'], ['2026-04-04', '2026-05-01'], ['2026-01-10', '2026-04-01']];
  for (const [name, loan] of Object.entries(MODELS)) {
    wrong[name] = refused[name] = none[name] = 0;
    for (const [d1, d2] of days) for (const a1 of [20_000, 50_000, 100_000, 250_000]) for (const a2 of [20_000, 50_000]) {
      const paid = two(d1, a1, d2, a2);
      if (wrongAfter(see(loan, add(d2, 1), paid)).length > 0) wrong[name]++;
      if (whyNot(loan, add(d2, 1), paid) !== '') refused[name]++;
    }
  }
  assert.deepEqual({ wrong, refused }, { wrong: none, refused: none });
});

test('150 made-up loans, nothing paid but principal: certified, and paying late costs nothing extra (fails on 0.25.0)', () => {
  let s = 7_919;
  const R = () => (s = (s * 48_271) % 2_147_483_647) / 2_147_483_647, int = (a, b) => a + Math.floor(R() * (b - a + 1)), pick = (a) => a[int(0, a.length - 1)], bad = [];
  for (let k = 0; k < 150; k++) {
    const loan = { ...LOAN, startDate: add('2026-01-01', int(0, 180)), principalCents: int(300, 2_500) * 1_000, termMonths: int(3, 14), annualRatePct: int(600, 2_900) / 100,
      partialMonths: pick(['BY_DAYS', 'WHOLE']), convention: pick(['THIRTY_360', 'ACTUAL_365']) };
    const due = see(loan, loan.startDate, []).bills.map((b) => b.dueDate), last = due.at(-1), onTime = [], received = { ...loan, regularPaymentsCountFrom: 'RECEIVED' };
    const extra = Array.from({ length: int(1, 2) }, (_, i) => ({ ...toPrincipal(pick(due), Math.round(loan.principalCents * pick([0.05, 0.1, 0.2, 0.3]))), id: `E${i}` }));
    // the same loan with every bill paid on its due date: nothing is late there, so its interest is not in doubt
    for (const day of due) {
      const open = see(received, day, [...extra, ...onTime]).bills.filter((b) => b.dueDate <= day).reduce((sum, b) => sum + b.remainingDueCents, 0);
      if (open > 0) onTime.push({ id: `B${day}`, effectiveDate: day, amountCents: open });
    }
    const right = interest(see(received, last, [...extra, ...onTime])), is = interest(see(loan, last, extra)), look = pick([last, add(last, int(1, 60))]), why = whyNot(loan, look, extra);
    if (is !== right) bad.push(`loan ${k}: ${is} instead of ${right}`);
    if (why) bad.push(`loan ${k}, ${look}: ${why.slice(0, 160)}`);
  }
  assert.deepEqual(bad, []);
});
