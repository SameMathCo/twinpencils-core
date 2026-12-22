import { test } from 'node:test';
import assert from 'node:assert/strict';
import { fileURLToPath } from 'node:url';
import { compare } from './comparator.mjs';
import { mkdtempSync, writeFileSync, rmSync } from 'node:fs';
import { tmpdir } from 'node:os';
import { join } from 'node:path';
import { compareFiles, run } from './compare.mjs';
import { caseIds, parseFile, referenceFile } from './io.mjs';

const file = (path) => fileURLToPath(new URL('../reference-data/installments/v1/' + path, import.meta.url));
const expected = (name) => referenceFile('expected', name);

test('an exact match concerns conformance, even on an indeterminate or unsupported decision', () => {
  const { results, exitCode } = run(['--all', file('expected')]);
  assert.equal(exitCode, 0);
  assert.equal(results.length, caseIds().length);
  for (const result of results) {
    assert.equal(result.verdict, 'MATCH');
    assert.deepEqual(result.differences, []);
    assert.equal(result.reportedStatus, expected(result.id).status);
    assert.equal(Object.hasOwn(result, 'valid'), false);
  }
  const ok = expected('permitted');
  assert.equal(compare(ok, Object.fromEntries(Object.entries(ok).reverse())).verdict, 'MATCH');
});

test('shows first wrong split and carried balance with signed reported minus expected cents', () => {
  const {
    results: [result],
    exitCode,
  } = run(['permitted', file('reports/stale-interest.json')]);
  assert.equal(exitCode, 1);
  assert.equal(result.verdict, 'MISMATCH');
  assert.deepEqual(result.differences[0], {
    path: '/schedule/1/interestCents',
    period: 2,
    dueDate: '2024-02-01',
    paymentId: 'P02',
    expected: 0,
    reported: 670,
    deltaCents: 670,
  });
  assert.equal(result.differences[1].deltaCents, -670);
  assert.equal(result.differences.find((d) => d.path === '/asOfBalanceCents').deltaCents, 670);
  assert.equal(
    result.differences.some((d) => d.period === 1),
    false,
  );
});

test('one cent of interest is visible even when the next allocation restores every total', () => {
  const ref = expected('unchanged');
  const reported = structuredClone(ref);
  // February starts at 66,998 cents. One percent is 669.98, which rounds to 670.
  reported.schedule[1].interestCents = 669;
  const february = { period: 2, dueDate: '2024-02-01', paymentId: 'P02' };
  const first = {
    path: '/schedule/1/interestCents',
    ...february,
    expected: 670,
    reported: 669,
    deltaCents: -1,
  };
  const isolated = compare(ref, reported);
  assert.equal(isolated.verdict, 'MISMATCH');
  assert.deepEqual(isolated.differences, [first]);

  // Retain both actual payments. Shift a cent into February principal and
  // back into March interest. The balance still clears and interest sums to 2,007.
  Object.assign(reported.schedule[1], { principalCents: 33333, closingCents: 33665 });
  Object.assign(reported.schedule[2], { openingCents: 33665, interestCents: 338, principalCents: 33665 });
  const result = compare(ref, reported);
  assert.equal(result.verdict, 'MISMATCH');
  assert.deepEqual(
    result.differences.map((d) => [d.path, d.deltaCents]),
    [
      ['/schedule/1/interestCents', -1],
      ['/schedule/1/principalCents', 1],
      ['/schedule/1/closingCents', -1],
      ['/schedule/2/openingCents', -1],
      ['/schedule/2/interestCents', 1],
      ['/schedule/2/principalCents', -1],
    ],
  );
});

test('a recast one period early changes both the boundary and the first affected installment', () => {
  // Both schedules are worked references. The January recast is the wrong
  // answer for a log that preserves the original rate through February.
  const result = compare(expected('after-second'), expected('permitted'));
  assert.equal(result.verdict, 'MISMATCH');
  const at = (path) => result.differences.find((d) => d.path === path);
  assert.deepEqual(at('/change/effectiveDate'), {
    path: '/change/effectiveDate',
    expected: '2024-02-01',
    reported: '2024-01-01',
  });
  assert.deepEqual(at('/change/afterPeriod'), { path: '/change/afterPeriod', expected: 2, reported: 1 });
  assert.equal(
    result.differences.some((d) => d.period === 1),
    false,
  );
  assert.deepEqual(at('/schedule/1/interestCents'), {
    path: '/schedule/1/interestCents',
    period: 2,
    dueDate: '2024-02-01',
    paymentId: 'P02',
    expected: 670,
    reported: 0,
    deltaCents: -670,
  });
  assert.equal(at('/totalInterestCents').deltaCents, -670);
});

test('returning the locked decision for the permitted case is a well-formed false rejection', () => {
  const result = compare(expected('permitted'), expected('prohibited'));
  assert.equal(result.verdict, 'MISMATCH');
  assert.deepEqual(result.differences, [{ path: '/status', expected: 'CALCULATED', reported: 'RULE_VIOLATION' }]);
});

test('a duplicate row replacing another receipt differs even at the same length and payment amount', () => {
  const ref = expected('permitted');
  const reported = structuredClone(ref);
  reported.schedule[2] = structuredClone(reported.schedule[1]);
  const result = compare(ref, reported);
  assert.equal(result.verdict, 'MISMATCH');
  assert.deepEqual(
    result.differences.map((d) => [d.path, d.expected, d.reported]),
    [
      ['/schedule/2/period', 3, 2],
      ['/schedule/2/dueDate', '2024-03-01', '2024-02-01'],
      ['/schedule/2/paymentId', 'P03', 'P02'],
      ['/schedule/2/openingCents', 33499, 66998],
      ['/schedule/2/closingCents', 0, 33499],
    ],
  );
});

test('a different policy decision, reason, or event position is a mismatch', () => {
  const ref = expected('prohibited');
  for (const [reported, path] of [
    [referenceFile('reports', 'ignored-prohibition'), '/status'],
    [referenceFile('reports', 'wrong-rejection'), '/code'],
    [{ ...ref, at: 1 }, '/at'],
  ]) {
    const result = compare(ref, reported);
    assert.equal(result.verdict, 'MISMATCH');
    assert.equal(result.differences[0].path, path);
  }
});

test('well-formed disagreements include identifiers, order, dates, nullable values and one-cent changes', () => {
  const ref = expected('permitted-forecast');
  for (const [change, path] of [
    [(r) => r.schedule[1].paymentCents++, '/schedule/1/paymentCents'],
    [
      (r) => {
        r.change.effectiveDate = '2024-01-02';
      },
      '/change/effectiveDate',
    ],
    [(r) => r.schedule.reverse(), '/schedule/0/period'],
    [
      (r) => {
        r.schedule[0].paymentId = 'OTHER';
      },
      '/schedule/0/paymentId',
    ],
    [
      (r) => {
        r.change = null;
      },
      '/change',
    ],
  ]) {
    const actual = structuredClone(ref);
    change(actual);
    const result = compare(ref, actual);
    assert.equal(result.verdict, 'MISMATCH');
    assert.equal(result.differences[0].path, path);
  }
});

test('extra and missing rows locate the unmatched position as well as the length difference', () => {
  const ref = expected('permitted');
  const extra = { ...ref.schedule[2], period: 4, dueDate: '2024-04-01', paymentId: 'P04' };
  const added = compare(ref, { ...ref, schedule: [...ref.schedule, extra] });
  assert.equal(added.verdict, 'MISMATCH');
  assert.deepEqual(added.differences, [
    { path: '/schedule', expectedLength: 3, reportedLength: 4 },
    { path: '/schedule/3', unexpected: true, period: 4, dueDate: '2024-04-01', paymentId: 'P04' },
  ]);
  const missing = compare(ref, { ...ref, schedule: ref.schedule.slice(0, 2) });
  assert.equal(missing.verdict, 'MISMATCH');
  assert.deepEqual(missing.differences, [
    { path: '/schedule', expectedLength: 3, reportedLength: 2 },
    { path: '/schedule/2', missing: true, period: 3, dueDate: '2024-03-01', paymentId: 'P03' },
  ]);
});

test('a malformed body on either side takes precedence over status disagreement and equality', () => {
  const ok = expected('permitted-forecast');
  const rejected = expected('prohibited');
  const cases = [
    [{ ...ok, 'a/b~c': 1 }, '/a~1b~0c'],
    [{ ...ok, schedule: null }, '/schedule'],
    [{ ...ok, schedule: [] }, '/schedule'],
    [{ ...ok, schedule: Array(13).fill(ok.schedule[0]) }, '/schedule'],
    [{ ...ok, asOf: '2024-02-30' }, '/asOf'],
    [{ ...ok, change: { ...ok.change, remainingMonths: 0 } }, '/change/remainingMonths'],
    [{ version: ok.version, status: 'RULE_VIOLATION' }, '/code'],
    [{ ...rejected, code: 'UNKNOWN' }, '/code'],
    [{ ...rejected, status: 'UNSUPPORTED' }, '/code'],
    [{ ...rejected, at: 14 }, '/at'],
    [{ ...rejected, schedule: [] }, '/schedule'],
  ];
  for (const [modify, path] of [
    [
      (r) => {
        r.paymentCents = '34002';
      },
      '/schedule/0/paymentCents',
    ],
    [
      (r) => {
        delete r.paymentId;
      },
      '/schedule/0/paymentId',
    ],
    [
      (r) => {
        r.extra = 0;
      },
      '/schedule/0/extra',
    ],
    [
      (r) => {
        r.interestCents = false;
      },
      '/schedule/0/interestCents',
    ],
    [
      (r) => {
        r.interestCents = 0.5;
      },
      '/schedule/0/interestCents',
    ],
  ]) {
    const broken = structuredClone(ok);
    modify(broken.schedule[0]);
    cases.push([broken, path]);
  }
  for (const [broken, path] of cases) {
    for (const valid of [ok, rejected]) {
      const result = compare(valid, broken);
      assert.equal(result.verdict, 'INVALID_RESULT', path);
      assert.equal(result.path, path);
      assert.equal(compare(broken, valid).verdict, 'INVALID_REFERENCE', path);
    }
    assert.equal(compare(broken, broken).verdict, 'INVALID_REFERENCE', path);
  }
});

test('CLI reports strict file errors separately from corrupt references, with exit code 2', (t) => {
  const folder = mkdtempSync(join(tmpdir(), 'installment-check-'));
  t.after(() => rmSync(folder, { recursive: true, force: true }));
  const broken = join(folder, 'broken.json');
  const good = file('expected/permitted.json');
  const valid = JSON.stringify(expected('permitted'));
  for (const [text, reason] of [
    [valid.replace('34002', '34002.00000000000000001'), /Decimal or exponent at offset/],
    [valid.replace('34002', '3.4002e4'), /integer literals/],
    [valid.replace('34002', '9007199254740992'), /outside safe range/],
    ['{"a":0,"a":0}', /Duplicate JSON key/],
    ['{', /Invalid JSON syntax/],
    [Buffer.from([0xff]), /Invalid UTF-8/],
    [JSON.stringify({ ...expected('permitted'), version: 'broken' }), /Expected validation-result/],
  ]) {
    writeFileSync(broken, text);
    const {
      results: [result],
      exitCode,
    } = run(['permitted', broken]);
    assert.equal(exitCode, 2);
    assert.equal(result.verdict, 'INVALID_RESULT');
    assert.match(result.reason, reason);
    const badRef = compareFiles(broken, good);
    assert.equal(badRef.verdict, 'INVALID_REFERENCE');
    assert.match(badRef.reason, reason);
    assert.equal(compareFiles(broken, join(folder, 'absent')).verdict, 'INVALID_REFERENCE');
  }
  const missing = run(['no-such-reference', good]);
  assert.equal(missing.exitCode, 2);
  assert.equal(missing.results[0].verdict, 'INVALID_REFERENCE');
  assert.equal(missing.results[0].reason, 'File not found');
});

test('bad envelopes and missing files fail closed, no dynamic import or command arguments', () => {
  const ref = expected('unchanged');
  for (const value of [null, {}, [], { ...ref, status: 'VALID' }, { ...ref, version: 'v2' }]) {
    assert.equal(compare(ref, value).verdict, 'INVALID_RESULT');
  }
  assert.equal(run(['--all', file('reports')]).exitCode, 2);
  assert.equal(run(['permitted', file('inputs')]).exitCode, 2);
  assert.equal(run(['permitted', file('inputs/permitted.json')]).exitCode, 2);
  assert.equal(run(['permitted', fileURLToPath(import.meta.url)]).exitCode, 2);
  assert.throws(() => run(['../permitted', file('inputs/permitted.json')]));
  assert.throws(() => run(['permitted', '--exec', 'anything']));
});

test('do not silently normalize duplicate names, unsafe integers or rounded fractional tokens', () => {
  for (const text of [
    '{"x":1,"x":2}',
    '{"x":0,"\\u0078":0}',
    '[{"a":0,"a":0}]',
    '9007199254740992',
    '0.000000000000000001',
    '34002.00000000000000001',
    '1e3',
    '1.0',
    '{}{}',
    ' '.repeat(65536) + '[]',
    '['.repeat(13) + ']'.repeat(13),
  ])
    assert.throws(() => parseFile(text));
  const valid = [{ id: 'escaped " 1.0 { \\ }' }, { id: 'P02', amount: -1 }];
  assert.deepEqual(parseFile(JSON.stringify(valid)), valid);
});
