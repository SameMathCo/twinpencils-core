// A card with $1,000.00 at 24%, January 2026, average daily balance, a year of 365 days.
// 1. The cardholder pays $1,500.00 on January 20. January 1 to 19 cost 19 days * $1,000.00 * 24% / 365 = $12.49.
//    $1,500.00 - $1,000.00 - $12.49 = $487.51 belongs to the cardholder: a credit balance (12 CFR 1026.11).
// 2. The cardholder pays $1,200.00 on January 10 and buys something for $200.00 on January 11. All is paid: only 9 days of interest, $5.92, are left.
// 3. A returned purchase, $1,500.00 on January 11: 10 days = $6.58, so $493.42 belongs to the cardholder.
// 4. $500.00 at 24% and $500.00 at 0%, all paid on January 10, a new purchase on January 20: the payment went where it had to go, so the certificate has to pass.
// `creditBalanceCents` and `openingCreditBalanceCents` are my names for it.
// All cards made up.  Run:  node --test a-card-paid-above-its-balance-keeps-the-rest.test.mjs
import test from 'node:test';
import assert from 'node:assert/strict';
import * as tp from '@samemathco/twinpencils-core';
await tp.init();

const PURCHASES = (openingBalanceCents, annualRatePct = 24, id = 'PURCHASES') => ({ id, kind: 'PURCHASE', openingBalanceCents, annualRatePct });
const JANUARY = (transactions, more) => ({ cycleStartDate: '2026-01-01', cycleEndDate: '2026-01-31', buckets: [PURCHASES(100_000)], transactions, ...more });
const pays = (date, amountCents) => ({ date, kind: 'PAYMENT', amountCents });
const buys = (date, amountCents, bucketId = 'PURCHASES') => ({ date, kind: 'CHARGE', amountCents, bucketId });
const returns = (date, amountCents, bucketId = 'PURCHASES') => ({ date, kind: 'CREDIT', amountCents, bucketId });

function month(cycle) {
  const r = tp.evaluateRevolvingCycle(cycle);
  const certificate = tp.certifyRevolvingAccount({ cycle });
  return { paid: r.totalPaymentsCents, interest: r.totalInterestCents, owed: r.closingTotalCents, cardholderHas: r.creditBalanceCents, minimumDue: r.newMinimumPaymentDueCents, certificate: certificate.status };
}

test('$1,500.00 paid on a balance of $1,000.00: $487.51 belongs to the cardholder', () => {
  assert.deepEqual(month(JANUARY([pays('2026-01-20', 150_000)])), { paid: 150_000, interest: 1_249, owed: 0, cardholderHas: 48_751, minimumDue: 0, certificate: 'CERTIFIED' });
});

test('$1,200.00 paid on January 10, a purchase of $200.00 on January 11: only $5.92 of interest is owed', () => {
  assert.deepEqual(month(JANUARY([pays('2026-01-10', 120_000), buys('2026-01-11', 20_000)])), { paid: 120_000, interest: 592, owed: 592, cardholderHas: 0, minimumDue: 592, certificate: 'CERTIFIED' });
});

test('a returned purchase of $1,500.00 on a balance of $1,000.00: $493.42 belongs to the cardholder', () => {
  assert.deepEqual(month(JANUARY([returns('2026-01-11', 150_000)])), { paid: 0, interest: 658, owed: 0, cardholderHas: 49_342, minimumDue: 0, certificate: 'CERTIFIED' });
});

test('a returned purchase of $700.00 on a card with $500.00 at 24% and $500.00 at 0%: the other $200.00 pay the second balance', () => {
  const r = month(JANUARY([returns('2026-01-11', 70_000)], { buckets: [PURCHASES(50_000), PURCHASES(50_000, 0, 'PROMO')] }));
  assert.deepEqual([r.interest, r.owed, r.cardholderHas, r.certificate], [329, 30_329, 0, 'CERTIFIED']);
});

test('February starts with the $487.51: of a purchase of $600.00 on February 10, $112.49 is left to pay', () => {
  // February 10 to 28: 19 days * $112.49 * 24% / 365 = $1.41.
  const february = { cycleStartDate: '2026-02-01', cycleEndDate: '2026-02-28', openingCreditBalanceCents: 48_751, buckets: [PURCHASES(0)], transactions: [buys('2026-02-10', 60_000)] };
  assert.deepEqual(month(february), { paid: 0, interest: 141, owed: 11_390, cardholderHas: 0, minimumDue: 2_500, certificate: 'CERTIFIED' });
});

test('two rates, all paid on January 10, a new purchase on January 20: the certificate passes', () => {
  const cycle = JANUARY([pays('2026-01-10', 100_000), buys('2026-01-20', 10_000)], { buckets: [PURCHASES(50_000), PURCHASES(50_000, 0, 'PROMO')] });
  const { invariants } = tp.certifyRevolvingAccount({ cycle });
  assert.deepEqual(invariants.filter((i) => !i.passed), []);
});

test('control: a payment below the balance goes to the higher rate first, and nothing else changes', () => {
  const cycle = JANUARY([pays('2026-01-10', 60_000)], { buckets: [PURCHASES(50_000, 0, 'PROMO'), PURCHASES(50_000)] });
  const r = tp.evaluateRevolvingCycle(cycle);
  assert.deepEqual(r.buckets.map((b) => [b.id, b.totalPaymentsCents, b.closingBalanceCents]), [['PROMO', 10_000, 40_000], ['PURCHASES', 50_000, 296]]);
  assert.deepEqual([r.totalPaymentsCents, r.closingTotalCents, tp.certifyRevolvingAccount({ cycle }).status], [60_000, 40_296, 'CERTIFIED']);
});

test('control: the purchase first, the $1,200.00 one day after it', () => {
  const r = tp.evaluateRevolvingCycle(JANUARY([buys('2026-01-11', 20_000), pays('2026-01-12', 120_000)]));
  assert.deepEqual([r.totalPaymentsCents, r.closingTotalCents], [120_000, 736]); // 10 days on $1,000.00 and 1 day on $1,200.00
});
