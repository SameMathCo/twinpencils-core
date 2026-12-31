#!/usr/bin/env node
// Puts the text of the guide (docs/integration) above every option, report field, value list and function of index.d.ts,
// so an editor shows it. A comment that a person wrote is never touched: only comments that end with `Guide: <page>` are ours.
// node scripts/ci/write-declaration-comments.mjs [--repo <dir>]   checks that nothing is missing or out of date
//   --write   writes packages/twinpencils-core/index.d.ts
// Node 20+, no dependencies.
import fs from 'node:fs';
import path from 'node:path';
import { readDeclarations, readTables } from './doc-tables.mjs';

const argv = process.argv.slice(2);
const at = argv.indexOf('--repo');
const repo = path.resolve(at === -1 ? '.' : argv[at + 1]);
const file = path.join(repo, 'packages/twinpencils-core/index.d.ts');
const before = fs.readFileSync(file, 'utf8');
const { objects, values, functions } = readDeclarations(before);

/** Plain text of a table cell. Braces go, because test-declaration-parity.mjs counts them inside unions. */
const plain = (cell) => cell.replace(/\*\*/g, '').replace(/\[([^\]]+)\]\([^)]*\)/g, '$1').replace(/\\\|/g, '|').replace(/[{}]/g, '').replace(/\*\//g, '* /').replace(/\s+/g, ' ').trim();
const text = new Map(); // 'ServicingDeposit.applyTo', "values:BillingModel" or 'function:init' -> lines
const add = (key, lines, page) => text.set(key, { lines: [...(text.get(key)?.lines ?? []), ...lines], page: page ?? text.get(key)?.page });
for (const table of readTables(path.join(repo, 'docs/integration'))) {
  const page = table.file.replace(/\.md$/, '');
  for (const { cells, names } of table.rows) {
    const [, what, when, without] = cells.map(plain);
    for (const name of names) {
      for (const of of table.of) {
        if (table.kind === 'report' && objects[of]?.[name]) add(`${of}.${name}`, [what], page);
        if (table.kind === 'options' && objects[of]?.[name]) add(`${of}.${name}`, [what, when && !/^Always\.?$/.test(when) && `Use it when: ${when}`, without && !/^Required\.?$/.test(without) && `Left out: ${without}`].filter(Boolean), page);
        if (table.kind === 'values' && values[of]?.includes(name)) add(`values:${of}`, [`- \`${name}\`: ${what}`], page);
        if (table.kind === 'arguments' && functions[of]?.some((p) => p.name === name)) add(`arguments:${of}`, [`@param ${name} ${what}`], page);
      }
      if (table.kind === 'functions') {
        const pages = [...cells.at(-1).matchAll(/\.\/([\w-]+)\.md/g)].map((m) => m[1]);
        add(`function:${name}`, [what], pages.join(', '));
      }
    }
  }
}
for (const name of Object.keys(functions)) if (text.has(`arguments:${name}`)) add(`function:${name}`, text.get(`arguments:${name}`).lines);

const block = (indent, { lines, page }) => (lines.length === 1 && lines[0].length < 150
  ? [`${indent}/** ${lines[0]} Guide: ${page} */`]
  : [`${indent}/**`, ...lines.map((l) => `${indent} * ${l}`), `${indent} * Guide: ${page}`, `${indent} */`]);
const OURS = /Guide: [\w, -]+\s*\*\/$/;

/** The declaration without our comments. */
function withoutOurs(source) {
  const out = [];
  const lines = source.split('\n');
  for (let i = 0; i < lines.length; i++) {
    if (!/^\s*\/\*\*/.test(lines[i])) { out.push(lines[i]); continue; }
    let end = i;
    while (!lines[end].trimEnd().endsWith('*/')) end++;
    if (!OURS.test(lines.slice(i, end + 1).join('\n').trimEnd())) out.push(...lines.slice(i, end + 1));
    i = end;
  }
  return out;
}

const missing = [];
let ours = 0;
let theirs = 0;
const out = [];
const lines = withoutOurs(before);
/** `name` of the branch that starts on line `i`, as readDeclarations names it. */
const branchAt = (i) => {
  let depth = 0;
  let name = 'other';
  for (let j = i; j < lines.length; j++) {
    if (depth === 1) for (const key of ['type', 'status', 'ok']) { const m = lines[j].match(new RegExp(`^\\s*(?:readonly\\s+)?${key}: '([^']+)'`)); if (m && name === 'other') name = m[1]; }
    for (const ch of lines[j].replace(/\/\*.*?\*\//g, '')) if (ch === '{') depth++; else if (ch === '}') depth--;
    if (depth === 0) break;
  }
  return name;
};
const put = (indent, key, label) => {
  const last = out.at(-1)?.trim() ?? '';
  if (last.endsWith('*/') || last.startsWith('//')) { theirs++; return; }
  const found = text.get(key);
  if (!found) { missing.push(label ?? key); return; }
  ours++;
  out.push(...block(indent, found));
};
let type = '';
let branch = '';
let depth = 0;
let comment = false;
lines.forEach((line, i) => {
  if (comment || /^\s*\/[*/]/.test(line)) { comment = /^\s*\/\*/.test(line) || comment ? !line.includes('*/') : false; out.push(line); return; }
  const start = line.match(/^export (interface|type) (\w+)/);
  if (depth === 0 && start) {
    type = start[2];
    branch = '';
    if (values[type]) put('', `values:${type}`);
  }
  const fn = line.match(/^export declare function (\w+)\(/);
  if (fn) put('', `function:${fn[1]}`);
  if (type && depth === 0 && /\{\s*$/.test(line) && !/^export interface/.test(line)) branch = branchAt(i);
  const field = depth === 1 && type && line.match(/^(\s*)(?:readonly\s+)?(\w+)\??\s*:/);
  if (field) {
    const key = [`${type}.${field[2]}`, `${type}/${branch}.${field[2]}`, `${type}/*.${field[2]}`].find((k) => text.has(k));
    put(field[1], key, `${type}${branch ? `/${branch}` : ''}.${field[2]}`);
  }
  out.push(line);
  for (const ch of line) if (ch === '{') depth++; else if (ch === '}') depth--;
  if (depth === 0 && /[;}]\s*$/.test(line)) { if (!line.startsWith('  ')) type = ''; branch = ''; }
});
const after = out.join('\n');
for (const m of missing) console.log(`NO TEXT  ${m}`);
console.log(`${ours} comments from the guide, ${theirs} written by people, ${missing.length} without a text`);
if (argv.includes('--write')) fs.writeFileSync(file, after);
else if (after !== before) console.log('index.d.ts is out of date: run this script with --write');
process.exit(missing.length || (!argv.includes('--write') && after !== before) ? 1 : 0);
