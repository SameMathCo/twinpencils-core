#!/usr/bin/env node
// Every option, value, change type, argument, report field, warning, difference cause and function has its own row
// in docs/integration, with no empty cell and no name that does not exist.
// node scripts/ci/test-doc-coverage.mjs [--repo <dir>]   checks
//   --partial   while pages are still missing: a type without any table is listed, not failed
//   --write     also writes docs/integration/options-a-z.md
// Node 20+, no dependencies.
import fs from 'node:fs';
import path from 'node:path';
import { readDeclarations, readTables } from './doc-tables.mjs';

const argv = process.argv.slice(2);
const at = argv.indexOf('--repo');
const repo = path.resolve(at === -1 ? '.' : argv[at + 1]);
const dir = path.join(repo, 'docs/integration');
const read = (p) => fs.readFileSync(path.join(repo, p), 'utf8');
const { objects, values, functions, literalsIn } = readDeclarations(read('packages/twinpencils-core/index.d.ts'));
const rust = (d) => fs.readdirSync(path.join(repo, d), { withFileTypes: true }).flatMap((e) => (e.isDirectory() ? rust(`${d}/${e.name}`) : e.name.endsWith('.rs') ? [`${d}/${e.name}`] : []));
const codesIn = (files, re) => [...new Set(files.flatMap((f) => [...read(f).matchAll(re)].map((m) => m[1])))];
const servicing = rust('crates/twinpencils-core/src/servicing').filter((f) => !/tests?/.test(f));
const wanted = {
  warnings: codesIn(servicing, /code: "([A-Z][A-Z0-9_]+)"/g),
  causes: codesIn(['crates/twinpencils-core/src/verify.rs'], /code: "([A-Z][A-Z0-9_]+)"/g),
  functions: Object.keys(functions),
};

const problems = [];
const home = new Map(); // 'ServicingDeposit.applyTo' -> { file, row }
const seenTypes = new Set();
const list = []; // for the A to Z page
const put = (key, table, row) => {
  if (home.has(key)) problems.push(`${table.file}:${row.line} ${key} already has a row in ${home.get(key).file}`);
  home.set(key, { file: table.file, row });
};

for (const table of readTables(dir)) {
  const where = `${table.file}:${table.line}`;
  if (!table.rows.length) problems.push(`${where} no table under this marker`);
  for (const row of table.rows) {
    if (row.cells.length !== table.head.length) problems.push(`${table.file}:${row.line} ${row.cells.length} cells, the header has ${table.head.length}`);
    if (row.cells.some((c) => !c)) problems.push(`${table.file}:${row.line} empty cell`);
    if (!row.names.length) problems.push(`${table.file}:${row.line} the first cell names nothing in backticks`);
    for (const name of row.names) {
      if (table.kind === 'options' || table.kind === 'report') {
        const types = table.of.filter((t) => objects[t]?.[name]);
        if (!types.length) problems.push(`${table.file}:${row.line} ${table.of.join(', ')} has no field ${name}`);
        for (const type of types) {
          const field = objects[type][name];
          put(`${type}.${name}`, table, row);
          list.push([name, table.kind === 'report' ? `in the result \`${type}\`` : `option of \`${type}\``, table.file]);
          if (!type.endsWith('/*')) for (const lit of literalsIn(field.type)) if (!row.text.includes(lit)) problems.push(`${table.file}:${row.line} ${type}.${name} does not mention '${lit}'`);
        }
      } else if (table.kind === 'values') {
        if (!values[table.of[0]]?.includes(name)) problems.push(`${table.file}:${row.line} ${table.of[0]} has no value ${name}`);
        put(`${table.of[0]}='${name}'`, table, row);
        list.push([name, `value of \`${table.of[0]}\``, table.file]);
      } else if (table.kind === 'arguments') {
        const fns = table.of.filter((f) => functions[f]?.some((p) => p.name === name));
        if (!fns.length) problems.push(`${table.file}:${row.line} ${table.of.join(', ')} has no argument ${name}`);
        for (const fn of fns) {
          put(`${fn}(${name})`, table, row);
          list.push([name, `argument of \`${fn}\``, table.file]);
        }
      } else {
        if (!wanted[table.kind].includes(name)) problems.push(`${table.file}:${row.line} there is no ${table.kind.replace(/s$/, '')} ${name}`);
        put(`${table.kind}:${name}`, table, row);
        list.push([name, { warnings: 'warning', causes: 'difference cause', functions: 'function' }[table.kind], table.file]);
      }
    }
  }
  table.of.forEach((t) => seenTypes.add(t));
}

const missing = [];
const open = [];
const need = (type, keys) => {
  const gone = keys.filter((k) => !home.has(k));
  if (gone.length === keys.length && !seenTypes.has(type)) open.push(`${type} (${keys.length})`);
  else missing.push(...gone);
};
for (const [type, fields] of Object.entries(objects)) if (Object.keys(fields).length) need(type, Object.keys(fields).map((f) => `${type}.${f}`));
for (const [type, vals] of Object.entries(values)) need(type, vals.map((v) => `${type}='${v}'`));
for (const [name, params] of Object.entries(functions)) if (params.length > 1) need(name, params.map((p) => `${name}(${p.name})`));
for (const kind of ['warnings', 'causes', 'functions']) need(kind, wanted[kind].map((n) => `${kind}:${n}`));
const index = fs.existsSync(path.join(dir, 'README.md')) ? fs.readFileSync(path.join(dir, 'README.md'), 'utf8') : '';
if (index) for (const [, name] of read('packages/twinpencils-core/index.d.ts').matchAll(/^export declare const (\w+)/gm)) if (!index.includes(`\`${name}\``)) missing.push(`constant ${name} in README.md`);

const byName = new Map();
for (const [name, what, file] of list) {
  if (!byName.has(name)) byName.set(name, new Map());
  const pages = byName.get(name);
  pages.set(file, [...(pages.get(file) ?? []), what]);
}
const az = [
  '# Options from A to Z', '',
  'Written by `node scripts/ci/test-doc-coverage.mjs --write` from the tables of the pages. Change the pages, not this list.', '',
  '| Name | What it is, and the page that explains it |', '|---|---|',
  ...[...byName].sort(([a], [b]) => a.toLowerCase().localeCompare(b.toLowerCase(), 'en') || (a < b ? -1 : 1)).map(([name, pages]) =>
    `| \`${name}\` | ${[...pages].map(([file, whats]) => `[${file.replace(/\.md$/, '')}](./${file}): ${[...new Set(whats)].join(', ')}`).join('; ')} |`),
  '',
].join('\n');
const azPath = path.join(dir, 'options-a-z.md');
if (argv.includes('--write')) fs.writeFileSync(azPath, az);
else if (!argv.includes('--partial') && (!fs.existsSync(azPath) || fs.readFileSync(azPath, 'utf8') !== az)) problems.push('options-a-z.md is out of date: run this script with --write');

for (const p of problems) console.log(`WRONG    ${p}`);
for (const m of missing) console.log(`MISSING  ${m}`);
for (const o of open) console.log(`NO TABLE ${o}`);
const failed = problems.length + missing.length + (argv.includes('--partial') ? 0 : open.length);
console.log(`${home.size} rows checked in ${dir.replace(repo + path.sep, '')}: ${problems.length} wrong, ${missing.length} missing, ${open.length} types without a table`);
process.exit(failed ? 1 : 0);
