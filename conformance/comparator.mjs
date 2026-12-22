// Pure comparison of decoded JSON. Never use a supplied report to compute a reference.
import { resultIssue } from './result-shape.mjs';

export function compare(expected, reported) {
  const referenceIssue = resultIssue(expected);
  if (referenceIssue) return { verdict: 'INVALID_REFERENCE', ...referenceIssue };
  const reportIssue = resultIssue(reported);
  if (reportIssue) return { verdict: 'INVALID_RESULT', expectedStatus: expected.status, ...reportIssue };

  const differences = [];
  function visit(left, right, path, context) {
    if (left === right) return;
    if (Array.isArray(left)) {
      if (left.length !== right.length) {
        differences.push({ path, expectedLength: left.length, reportedLength: right.length });
      }
      for (let index = 0; index < Math.max(left.length, right.length); index++) {
        const child = path + '/' + index;
        const row = left[index] ?? right[index];
        const location = { period: row.period, dueDate: row.dueDate, paymentId: row.paymentId };
        if (!left[index]) differences.push({ path: child, ...location, unexpected: true });
        else if (!right[index]) differences.push({ path: child, ...location, missing: true });
        else visit(left[index], right[index], child, location);
      }
      return;
    }
    // Both objects have the same closed shape after structural validation.
    if (left !== null && right !== null && typeof left === 'object' && typeof right === 'object') {
      for (const key of Object.keys(left)) visit(left[key], right[key], path + '/' + key, context);
      return;
    }
    const diff = { path, ...context, expected: left, reported: right };
    if (path.endsWith('Cents')) diff.deltaCents = right - left;
    differences.push(diff);
  }

  if (expected.status !== reported.status) visit(expected.status, reported.status, '/status');
  else visit(expected, reported, '');
  return {
    verdict: differences.length ? 'MISMATCH' : 'MATCH',
    expectedStatus: expected.status,
    reportedStatus: reported.status,
    differences,
  };
}
