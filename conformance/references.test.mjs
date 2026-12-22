import { test } from 'node:test';
import assert from 'node:assert/strict';
import { readdirSync } from 'node:fs';
import { caseIds, readJson, referenceFile } from './io.mjs';

test('every input has one static expectation and the hypothetical profiles differ on the same events', () => {
  const outputs = readdirSync(new URL('../reference-data/installments/v1/expected/', import.meta.url));
  assert.deepEqual(
    outputs.filter((name) => name.endsWith('.json')).sort(),
    caseIds().map((name) => name + '.json'),
  );
  const permitted = referenceFile('inputs', 'permitted');
  const prohibited = referenceFile('inputs', 'prohibited');
  assert.deepEqual(prohibited, { ...permitted, productId: 'synthetic-locked.v1' });
  assert.deepEqual(referenceFile('expected', 'prohibited'), {
    version: 'validation-result.v1',
    status: 'RULE_VIOLATION',
    code: 'ZERO_PROHIBITED',
    at: 2,
  });
  const statuses = {};
  for (const name of caseIds()) {
    const result = referenceFile('expected', name);
    statuses[result.status] = (statuses[result.status] ?? 0) + 1;
    if (result.status !== 'CALCULATED') {
      assert.deepEqual(Object.keys(result).sort(), ['at', 'code', 'status', 'version']);
      assert.ok(result.at >= 0 && result.at <= referenceFile('inputs', name).events.length);
    }
  }
  assert.deepEqual(statuses, {
    CALCULATED: 12,
    INVALID_INPUT: 3,
    AMBIGUOUS: 2,
    INDETERMINATE: 2,
    RULE_VIOLATION: 6,
    UNSUPPORTED: 5,
  });
});

test('the unchanged controls retain the original leap-february example exactly', () => {
  const examples = readJson(new URL('../contracts/fixed-monthly/v1/examples.json', import.meta.url));
  const { input, expected } = examples.find((example) => example.name === 'leap-february');
  for (const name of ['unchanged', 'locked-unchanged']) {
    assert.deepEqual(referenceFile('inputs', name).contract, input);
    const control = referenceFile('expected', name);
    assert.equal(control.change, null);
    assert.equal(control.originalPaymentCents, expected.regularPaymentCents);
    assert.deepEqual(
      control.schedule.map(({ paymentId, annualRateBps, ...row }) => row),
      expected.schedule,
    );
  }
});

// Bound the quote using the final debt at half a cent either side. Carry
// fractional debt exactly between level payments, with no calculator imports.
function checkQuote({ principalCents, annualRateBps, termMonths }, quote) {
  function debtSignNumerator(halfCents) {
    let balance = 2n * BigInt(principalCents);
    let denominator = 1n;
    for (let i = 0; i < termMonths; i++) {
      denominator *= 120000n;
      balance = balance * (120000n + BigInt(annualRateBps)) - BigInt(halfCents) * denominator;
    }
    return balance;
  }
  const lower = debtSignNumerator(quote * 2 - 1);
  const upper = debtSignNumerator(quote * 2 + 1);
  assert.ok(lower >= 0n && upper <= 0n);
  if (lower === 0n || upper === 0n) assert.equal(quote % 2, 0);
}

function nearestEven(value, numerator, denominator) {
  const twiceError = 2 * Math.abs(value * denominator - numerator);
  assert.ok(Number.isSafeInteger(twiceError));
  assert.ok(twiceError < denominator || (twiceError === denominator && value % 2 === 0));
}

function due(start, period) {
  const [year, month] = start.split('-').map(Number);
  return new Date(Date.UTC(year, month - 1 + period, 1)).toISOString().slice(0, 10);
}

test('independent integer checks of quotes, recasts, actuals, forecasts and conservation', () => {
  for (const name of caseIds()) {
    const output = referenceFile('expected', name);
    if (output.status !== 'CALCULATED') continue;
    const { contract, events, asOf, productId } = referenceFile('inputs', name);
    const { termMonths, annualRateBps, startDate } = contract;
    const { change, schedule } = output;
    const modification = events.find((event) => event.type === 'rate_change');
    const payments = events.filter((event) => event.type === 'payment');
    assert.equal(output.productId, productId);
    assert.equal(output.asOf, asOf);
    assert.equal(output.maturityDate, due(startDate, termMonths));
    assert.equal(schedule.length, termMonths);
    assert.deepEqual(
      events.map((event) => event.sequence),
      events.map((_, index) => index + 1),
    );
    assert.equal(payments.length, schedule.filter((row) => row.dueDate <= asOf).length);
    checkQuote(contract, output.originalPaymentCents);
    if (modification) {
      assert.equal(productId, 'synthetic-relief.v1');
      assert.equal(events.length, payments.length + 1);
      assert.equal(change.eventId, modification.id);
      assert.equal(change.effectiveDate, modification.effectiveDate);
      assert.equal(change.afterPeriod, modification.sequence - 1);
      assert.equal(change.effectiveDate, schedule[change.afterPeriod - 1].dueDate);
      assert.equal(change.fromBps, annualRateBps);
      assert.equal(change.toBps, 0);
      assert.equal(modification.annualRateBps, 0);
      assert.equal(change.remainingMonths, termMonths - change.afterPeriod);
      assert.equal(change.remainingPrincipalCents, schedule[change.afterPeriod - 1].closingCents);
      nearestEven(change.regularPaymentCents, change.remainingPrincipalCents, change.remainingMonths);
    } else assert.equal(change, null);

    let balance = contract.principalCents,
      asOfBalance = balance,
      interest = 0,
      cash = 0;
    for (const [index, row] of schedule.entries()) {
      const post = change && index >= change.afterPeriod;
      assert.equal(row.period, index + 1);
      assert.equal(row.dueDate, due(startDate, index + 1));
      assert.equal(row.openingCents, balance);
      assert.equal(row.annualRateBps, post ? 0 : annualRateBps);
      nearestEven(row.interestCents, balance * row.annualRateBps, 120000);
      if (index < termMonths - 1)
        assert.equal(row.paymentCents, post ? change.regularPaymentCents : output.originalPaymentCents);
      else assert.equal(row.principalCents, balance);
      assert.equal(row.paymentCents, row.principalCents + row.interestCents);
      balance -= row.principalCents;
      assert.equal(row.closingCents, balance);
      interest += row.interestCents;
      cash += row.paymentCents;
      if (row.dueDate <= asOf) {
        const receipt = payments[index];
        assert.equal(row.dueDate, receipt.effectiveDate);
        assert.equal(row.paymentId, receipt.id);
        assert.equal(row.paymentCents, receipt.amountCents);
        asOfBalance -= receipt.amountCents - row.interestCents;
      } else assert.equal(row.paymentId, null);
    }
    assert.equal(balance, 0);
    assert.equal(output.asOfBalanceCents, asOfBalance);
    assert.equal(output.totalInterestCents, interest);
    assert.equal(output.totalPaymentCents, cash);
    assert.equal(cash, contract.principalCents + interest);
  }
});

test('forecasts separate principal received through cut-off from future payments and interest', () => {
  const start = referenceFile('expected', 'forecast-start');
  assert.equal(start.asOfBalanceCents, 10275);
  assert.equal(start.originalPaymentCents, 10344);
  assert.equal(start.totalPaymentCents, 10343);
  assert.deepEqual(
    start.schedule.map((row) => row.paymentId),
    [null],
  );

  const mid = referenceFile('expected', 'forecast-mid-period');
  const full = referenceFile('expected', 'year-rollover');
  assert.equal(mid.asOfBalanceCents, 123457 - 24446 - 24568);
  assert.equal(mid.totalInterestCents, 1858);
  assert.equal(mid.totalPaymentCents, 125315);
  assert.deepEqual(
    mid.schedule,
    full.schedule.map((row, i) => (i < 2 ? row : { ...row, paymentId: null })),
  );
  assert.equal(full.asOfBalanceCents, 0);
  const recast = referenceFile('expected', 'recast-thirds');
  assert.deepEqual(recast.schedule.slice(0, 2), full.schedule.slice(0, 2));
  assert.equal(recast.maturityDate, full.maturityDate);
  assert.deepEqual(
    recast.schedule.slice(2).map((row) => row.paymentCents),
    [24814, 24814, 24815],
  );
  assert.equal(recast.totalInterestCents, 617 + 495);
});
