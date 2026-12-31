#!/usr/bin/env node
// Runs the js examples in docs/integration. All js blocks of a page run as one module, in order.
//   expression; // => value        the value has to be exactly this
//   expression; // throws text     has to throw an error that contains this text
// node scripts/ci/test-doc-examples.mjs --pkg <package dir>/index.mjs [--docs docs/integration] [page ...]
// Node 20+, no dependencies, writes nothing.
import fs from 'node:fs';
import path from 'node:path';
import { pathToFileURL } from 'node:url';

const argv = process.argv.slice(2);
const opt = (name, fallback) => { const i = argv.indexOf(`--${name}`); return i === -1 ? fallback : argv.splice(i, 2)[1]; };
const pkg = pathToFileURL(path.resolve(opt('pkg', 'packages/twinpencils-core/index.mjs'))).href;
const docs = path.resolve(opt('docs', 'docs/integration'));
const pages = argv.length ? argv : fs.readdirSync(docs).filter((f) => f.endsWith('.md')).sort();

const helpers = `
import __assert from 'node:assert/strict';
let __n = 0;
const __bad = [];
const __eq = (where, got, want) => { __n++; try { __assert.deepStrictEqual(got, want); } catch { __bad.push(where + ' is ' + JSON.stringify(got) + ', the page says ' + JSON.stringify(want)); } };
const __throws = (where, run, text) => { __n++; try { run(); __bad.push(where + ' does not throw'); } catch (e) { if (!String(e?.message ?? e).includes(text)) __bad.push(where + ' throws ' + (e?.message ?? e)); } };
export const __result = () => ({ n: __n, bad: __bad });
`;

let failed = 0;
let checked = 0;
for (const page of pages) {
  const lines = fs.readFileSync(path.join(docs, page), 'utf8').split('\n');
  const code = [];
  let inside = false;
  lines.forEach((line, i) => {
    if (!inside) { inside = line === '```js'; return; }
    if (line === '```') { inside = false; return; }
    const m = line.match(/^(\s*)(.+?);\s*\/\/ (=>|throws) (.+)$/);
    const where = JSON.stringify(`${page}:${i + 1}`);
    if (!m) code.push(line);
    else if (m[3] === '=>') code.push(`${m[1]}__eq(${where}, ${m[2]}, ${m[4]});`);
    else code.push(`${m[1]}__throws(${where}, () => (${m[2]}), ${JSON.stringify(m[4])});`);
  });
  if (!code.length) continue;
  const source = helpers + code.join('\n').replaceAll("'@samemathco/twinpencils-core'", JSON.stringify(pkg));
  try {
    const mod = await import(`data:text/javascript;base64,${Buffer.from(source).toString('base64')}`);
    const { n, bad } = mod.__result();
    checked += n;
    failed += bad.length;
    console.log(`${bad.length ? 'not ok' : 'ok'} ${page}: ${n - bad.length} of ${n} examples`);
    for (const b of bad) console.log(`   ${b}`);
  } catch (e) {
    failed++;
    console.log(`not ok ${page}: ${e?.message ?? e}`);
  }
}
console.log(`${checked} examples checked, ${failed} wrong`);
process.exit(failed ? 1 : 0);
