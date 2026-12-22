#!/usr/bin/env node
import { join } from 'node:path';
import { realpathSync } from 'node:fs';
import { fileURLToPath } from 'node:url';
import { caseIds, JsonFileError, readJson, referencePath } from './io.mjs';
import { compare } from './comparator.mjs';
import { resultIssue } from './result-shape.mjs';

export function compareFiles(reference, file) {
  let expected, reported;
  try {
    expected = readJson(reference);
  } catch (error) {
    if (!(error instanceof JsonFileError)) throw error;
    return { verdict: 'INVALID_REFERENCE', reason: error.message };
  }
  try {
    reported = readJson(file);
  } catch (error) {
    if (!(error instanceof JsonFileError)) throw error;
    // Prioritize reference defects even when the report is unreadable too.
    const issue = resultIssue(expected);
    if (issue) return { verdict: 'INVALID_REFERENCE', ...issue };
    return { verdict: 'INVALID_RESULT', expectedStatus: expected.status, reason: error.message };
  }
  return compare(expected, reported);
}

export function compareFile(id, file) {
  return { id, ...compareFiles(referencePath('expected', id), file) };
}

export function run(args) {
  if (args.length !== 2)
    throw new Error('Usage: node conformance/compare.mjs CASE result.json | --all result-directory');
  const [id, path] = args;
  const results =
    id === '--all' ? caseIds().map((name) => compareFile(name, join(path, name + '.json'))) : [compareFile(id, path)];
  const exitCode = results.some((r) => r.verdict === 'INVALID_RESULT' || r.verdict === 'INVALID_REFERENCE')
    ? 2
    : results.some((r) => r.verdict === 'MISMATCH')
      ? 1
      : 0;
  return { results, exitCode };
}

if (import.meta.main ?? (process.argv[1] && realpathSync(process.argv[1]) === fileURLToPath(import.meta.url))) {
  try {
    const { results, exitCode } = run(process.argv.slice(2));
    console.log(JSON.stringify(results, null, 2));
    process.exitCode = exitCode;
  } catch {
    console.error(
      'Check case ID, reference files and arguments. Usage: node conformance/compare.mjs CASE result.json | --all result-directory',
    );
    process.exitCode = 2;
  }
}
