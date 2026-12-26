#!/usr/bin/env node
// Every rule in docs/STANDARDS.md has a source or a decision record, every rule marked "Checked" has a non-todo test
// whose name starts with its number, every ./decisions/ link exists, no "Rules without a public source" row says
// "no record", and reference-data/appendix-j.json parses with all 21 printed examples.
// Run from the root of the repository:  node scripts/ci/check-standards.mjs
import fs from 'node:fs';
import path from 'node:path';

const PAGE = 'docs/STANDARDS.md';
const TESTS = 'conformance/standards';
const APP_J = 'reference-data/appendix-j.json';
const problems = [];
const page = fs.readFileSync(PAGE, 'utf8');
const tests = fs
  .readdirSync(TESTS)
  .filter(f => f.endsWith('.test.mjs'))
  .map(f => fs.readFileSync(path.join(TESTS, f), 'utf8'))
  .join('\n');

const tested = new Set();
const todoTested = new Set();
for (const m of tests.matchAll(/\btest\(\s*(['"`])([A-Z]-\d+) [^\n]*?(?:\{([^}]*)\})?/g)) {
  const id = m[2];
  const opts = m[3] ?? '';
  if (/\btodo\s*:/.test(opts)) {
    todoTested.add(id);
  } else {
    tested.add(id);
  }
}

const rules = new Map();
for (const line of page.split('\n')) {
  const id = line.match(/^\| \*\*([A-Z]-\d+)\*\* \|/)?.[1];
  if (!id) continue;
  const [, , rule, source, status] = line.split(/(?<!\\)\|/).map(cell => cell.trim());
  if (rules.has(id)) problems.push(`${id} is on the page twice`);
  rules.set(id, { rule, source: source ?? '', status: status ?? '' });
}
if (rules.size === 0) problems.push('no rules found on the page');

for (const [id, { source, status }] of rules) {
  const namesAnother = [...source.matchAll(/\b([A-Z]-\d+)\b/g)].some(m => m[1] !== id && rules.has(m[1]));
  if (!/\]\((https:\/\/|\.\/decisions\/)/.test(source) && !namesAnother) {
    problems.push(`${id} has no source and no decision record`);
  }
  if (!/\b(Checked|Open: #\d+|Stated|Not offered)/.test(status)) {
    problems.push(`${id} has no status`);
  }
  if (/\bChecked\b/.test(status)) {
    if (!tested.has(id)) problems.push(`${id} is marked Checked, but no active (non-todo) test starts with its number`);
    if (todoTested.has(id)) problems.push(`${id} is marked Checked, but has a todo test`);
  }
}
for (const id of new Set([...tested, ...todoTested])) {
  if (!rules.has(id)) problems.push(`a test names ${id}, which isn't on the page`);
}

// Check every ./decisions/ link anywhere on docs/STANDARDS.md
for (const [, file] of page.matchAll(/\]\(\.\/(decisions\/[^)#]+)/g)) {
  if (!fs.existsSync(path.join('docs', file))) {
    problems.push(`broken decision-record link: docs/${file} doesn't exist`);
  }
}

// Ensure "Rules without a public source" table has zero "no record" cells
const noSourceSection = page.split(/^## Rules without a public source$/m)[1]?.split(/^## /m)[0] ?? '';
if (!noSourceSection) {
  problems.push('missing section: ## Rules without a public source');
} else if (/\bno record\b/i.test(noSourceSection)) {
  problems.push('"Rules without a public source" still contains "no record"');
}

// Validate reference-data/appendix-j.json
try {
  const appJ = JSON.parse(fs.readFileSync(APP_J, 'utf8'));
  if (!Array.isArray(appJ.examples) || appJ.examples.length !== 21) {
    problems.push(`${APP_J}: expected 21 examples, got ${appJ.examples?.length}`);
  } else {
    for (const ex of appJ.examples) {
      if (!ex.paragraph || !ex.aprPct || !Array.isArray(ex.advances) || !ex.advances.length || !Array.isArray(ex.payments) || !ex.payments.length) {
        problems.push(`${APP_J}: invalid entry ${JSON.stringify(ex.paragraph)}`);
      }
    }
  }
} catch (err) {
  problems.push(`${APP_J}: failed to parse (${err.message})`);
}

for (const p of problems) console.error(p);
console.log(`${rules.size} rules, ${tested.size} with active test(s), ${problems.length} problems`);
process.exitCode = problems.length ? 1 : 0;
