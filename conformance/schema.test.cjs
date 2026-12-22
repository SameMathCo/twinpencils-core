// Optional structural checks with the existing local Ajv 8 installation. No remote schema loading.
const { test } = require('node:test');
const assert = require('node:assert/strict');
const { readdirSync, readFileSync } = require('node:fs');
const { join } = require('node:path');
const Ajv = require('ajv');
const formats = require('ajv-formats');
const ajv = new Ajv({ strict: true, allErrors: true });
formats(ajv);
ajv.addSchema(
  require('../contracts/fixed-monthly/v1/request.schema.json'),
  'https://lendpeak.invalid/contracts/fixed-monthly/v1/request.schema.json',
);
const request = ajv.compile(require('../contracts/transaction-log/v1/request.schema.json'));
const response = ajv.compile(require('../contracts/validation-result/v1/result.schema.json'));
const catalog = ajv.compile(require('../products/fixed-installment/v1/rules.schema.json'));
const rules = require('../products/fixed-installment/v1/rules.json');
const corpus = join(__dirname, '../reference-data/installments/v1');
const read = (folder, name) => JSON.parse(readFileSync(join(corpus, folder, name), 'utf8'));

test('only deliberate structural negatives fall outside the request schema', () => {
  const negatives = new Set([
    'extension.json',
    'impossible-date.json',
    'missing-product.json',
    'missing-sequence.json',
  ]);
  for (const name of readdirSync(join(corpus, 'inputs')).filter((n) => n.endsWith('.json'))) {
    assert.equal(request(read('inputs', name)), !negatives.delete(name), name + ' ' + ajv.errorsText(request.errors));
    assert.ok(response(read('expected', name)), name + ' ' + ajv.errorsText(response.errors));
  }
  assert.equal(negatives.size, 0);
  for (const name of readdirSync(join(corpus, 'reports')).filter((n) => n.endsWith('.json'))) {
    assert.ok(response(read('reports', name)), name + ' ' + ajv.errorsText(response.errors));
  }
});

test('rules and requests reject extra keys and mixed event payloads', () => {
  assert.ok(catalog(rules));
  assert.equal(catalog({ ...rules, profiles: [{ id: 'example.v1' }] }), false);
  assert.equal(catalog({ ...rules, unknown: 0 }), false);
  const input = read('inputs', 'permitted.json');
  assert.equal(request({ ...input, reported: {} }), false);
  for (const patch of [
    { annualRateBps: 0 },
    { amountCents: 1.1 },
    { id: 'lowercase' },
    { reportedInterestCents: 1000 },
  ]) {
    assert.equal(request({ ...input, events: [{ ...input.events[0], ...patch }] }), false);
  }
});

test('closed result shapes and paired status codes', () => {
  const ok = read('expected', 'permitted.json');
  const failure = read('expected', 'prohibited.json');
  for (const invalid of [
    { ...ok, schedule: [] },
    { ...ok, schedule: [{ ...ok.schedule[0], principalCents: 0.1 }] },
    { ...ok, change: { ...ok.change, annualRate: 0 } },
    { ...ok, code: 'LOG' },
    { ...failure, status: 'UNSUPPORTED' },
    { ...failure, code: 'MISSING_PRODUCT' },
    { ...failure, schedule: [] },
    { ...failure, at: 14 },
    { ...failure, version: 'validation-result.v2' },
  ])
    assert.equal(response(invalid), false);
});

test('request and catalog schemas leave ordering, unique IDs and policy decisions to the adapter', () => {
  for (const name of ['ambiguous-order', 'duplicate-id', 'negative-target', 'prohibited', 'future-event']) {
    assert.ok(request(read('inputs', name + '.json')), name);
  }
  assert.ok(catalog({ ...rules, profiles: [rules.profiles[0], rules.profiles[0]] }));
  const log = read('inputs', 'permitted.json');
  for (const patch of [{ version: false }, { currency: 42 }, { dayCount: null }, { rounding: {} }]) {
    assert.equal(request({ ...log, contract: { ...log.contract, ...patch } }), false);
  }
  assert.equal(request({ version: log.version, events: 13 }), false);
  assert.equal(request({ ...log, events: Array(14).fill(log.events[0]) }), false);
});

test('standalone result checks agree with draft 7 on examples, malformed bodies and structural limits', async () => {
  const { resultIssue } = await import('./result-shape.mjs');
  function check(value, valid) {
    assert.equal(response(value), valid, ajv.errorsText(response.errors));
    assert.equal(resultIssue(value) === undefined, valid, JSON.stringify(value));
  }
  for (const folder of ['expected', 'reports']) {
    for (const name of readdirSync(join(corpus, folder)).filter((n) => n.endsWith('.json')))
      check(read(folder, name), true);
  }
  const ok = read('expected', 'permitted.json');
  const failure = read('expected', 'prohibited.json');
  for (const object of [ok, ok.schedule[0], ok.change, failure]) {
    const wrap = (part) =>
      object === ok.schedule[0] ? { ...ok, schedule: [part] } : object === ok.change ? { ...ok, change: part } : part;
    check(wrap({ ...object, unexpected: true }), false);
    for (const key of Object.keys(object)) {
      const copy = { ...object };
      delete copy[key];
      check(wrap(copy), false);
    }
  }
  for (const value of [
    null,
    { ...ok, asOf: '2025-02-29' },
    { ...ok, asOf: '2025-02-01T00:00Z' },
    { ...ok, productId: 'invalid' },
    { ...ok, schedule: [] },
    { ...ok, schedule: Array(13).fill(ok.schedule[0]) },
    { ...ok, schedule: [{ ...ok.schedule[0], paymentId: 4 }] },
    { ...ok, change: { ...ok.change, toBps: -1 } },
    { ...ok, totalPaymentCents: 130000001 },
    { ...failure, status: 'INDETERMINATE' },
    { ...failure, code: 'LOG' },
    { ...failure, at: 1.5 },
    { ...failure, at: 14 },
  ])
    check(value, false);

  // These are structurally possible reports. Exact comparison still catches
  // impossible positions, wrong targets, dates and arithmetic for the case.
  for (const value of [
    { ...failure, at: 0 },
    { ...ok, change: { ...ok.change, toBps: 1 } },
    { ...ok, asOf: '2024-02-29' },
    { ...ok, totalInterestCents: 0 },
    { ...ok, schedule: ok.schedule.slice(0, 1) },
  ])
    check(value, true);
});
