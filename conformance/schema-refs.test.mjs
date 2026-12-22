// Zero-dependency offline verification of v1 JSON Schema $id / relative $ref resolution
// and consistency across contracts/, conformance/schema.test.cjs, and README docs.
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';
import { test } from 'node:test';
import { fileURLToPath } from 'node:url';

const root = path.resolve(path.dirname(fileURLToPath(import.meta.url)), '..');
const readText = (rel) => fs.readFileSync(path.join(root, rel), 'utf8');
const readJson = (rel) => JSON.parse(readText(rel));

test('all 5 v1 JSON Schema files parse cleanly as draft-07 closed schemas', () => {
  const schemas = [
    'contracts/fixed-monthly/v1/request.schema.json',
    'contracts/fixed-monthly/v1/response.schema.json',
    'contracts/transaction-log/v1/request.schema.json',
    'contracts/validation-result/v1/result.schema.json',
    'products/fixed-installment/v1/rules.schema.json',
  ];
  for (const rel of schemas) {
    const schema = readJson(rel);
    assert.equal(schema.$schema, 'http://json-schema.org/draft-07/schema#', `${rel} must be draft-07`);
    if (Array.isArray(schema.oneOf)) {
      assert.ok(schema.oneOf.length >= 2, `${rel} oneOf must list branches`);
      for (const branch of schema.oneOf) {
        assert.equal(branch.type, 'object', `${rel} oneOf branch must be object`);
        assert.equal(branch.additionalProperties, false, `${rel} oneOf branch must close additionalProperties`);
      }
    } else {
      assert.equal(schema.type, 'object', `${rel} top-level must be object`);
      assert.equal(schema.additionalProperties, false, `${rel} must close additionalProperties`);
    }
  }
});

test('transaction-log.v1 relative $ref resolves via $id to exact URI registered in schema.test.cjs and README', () => {
  const txSchema = readJson('contracts/transaction-log/v1/request.schema.json');
  const baseId = txSchema.$id;
  const relRef = txSchema.properties.contract.$ref;
  assert.equal(baseId, 'https://lendpeak.invalid/contracts/transaction-log/v1/request.schema.json');
  assert.equal(relRef, '../../fixed-monthly/v1/request.schema.json');

  // RFC 3986 resolution (same rule used by Ajv / JSON Schema draft-07)
  const resolvedRef = new URL(relRef, baseId).href;
  assert.equal(resolvedRef, 'https://lendpeak.invalid/contracts/fixed-monthly/v1/request.schema.json');

  // Confirm conformance/schema.test.cjs and contracts/transaction-log/v1/README.md register that exact URI
  const schemaTest = readText('conformance/schema.test.cjs');
  const txReadme = readText('contracts/transaction-log/v1/README.md');
  assert.ok(schemaTest.includes(`'${resolvedRef}'`), 'conformance/schema.test.cjs must register resolved $ref URI');
  assert.ok(txReadme.includes(`\`${resolvedRef}\``), 'contracts/transaction-log/v1/README.md must document resolved $ref URI');

  // Demonstrate why changing $id alone breaks offline resolution
  const hypotheticalNewBase = 'https://samemath.invalid/contracts/transaction-log/v1/request.schema.json';
  assert.notEqual(new URL(relRef, hypotheticalNewBase).href, resolvedRef);
});

test('runtime core crates and comparator do not depend on schema $id or title strings', () => {
  const runtimeFiles = [
    'crates/twinpencils-core/src/fixed_monthly.rs',
    'crates/twinpencils-core/src/transaction_log.rs',
    'crates/twinpencils-wasm/src/lib.rs',
    'crates/twinpencils-cli/src/main.rs',
    'conformance/comparator.mjs',
    'conformance/result-shape.mjs',
  ];
  for (const rel of runtimeFiles) {
    const content = readText(rel);
    assert.doesNotMatch(content, /lendpeak\.invalid/i, `${rel} should not hardcode schema $id`);
  }
});
