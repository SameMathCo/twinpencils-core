// Shared by test-doc-coverage.mjs and write-declaration-comments.mjs. Reads files only, no dependencies.
import fs from 'node:fs';
import path from 'node:path';

const PAIRS = { '{': '}', '(': ')', '[': ']' };

/** Splits `text` at `sep` where no bracket or quote is open. */
export function splitTop(text, sep) {
  const parts = [];
  let depth = 0;
  let quote = '';
  let start = 0;
  for (let i = 0; i < text.length; i++) {
    const ch = text[i];
    if (quote) { if (ch === quote) quote = ''; continue; }
    if (ch === "'" || ch === '"') quote = ch;
    else if (PAIRS[ch]) depth++;
    else if (ch === '}' || ch === ')' || ch === ']') depth--;
    else if (ch === sep && depth === 0) { parts.push(text.slice(start, i)); start = i + 1; }
  }
  parts.push(text.slice(start));
  return parts.map((p) => p.trim()).filter(Boolean);
}

function members(body) {
  const out = {};
  for (const part of splitTop(body, ';')) {
    const m = part.match(/^(?:readonly\s+)?(\w+)(\??)\s*:\s*([\s\S]+)$/);
    if (m) out[m[1]] = { optional: m[2] === '?', type: m[3].replace(/\s+/g, ' ').trim() };
  }
  return out;
}

const literalsIn = (type) => [...type.matchAll(/'([^']+)'/g)].map((m) => m[1]);
const isObject = (p) => p.startsWith('{') && p.endsWith('}');

function branchName(fields) {
  for (const key of ['type', 'status', 'ok']) {
    const m = fields[key]?.type.match(/^'([^']+)'$/);
    if (m) return m[1];
  }
  return 'other';
}

/** Every exported type, value and function of a declaration file. */
export function readDeclarations(source) {
  const text = source.replace(/\/\*[\s\S]*?\*\//g, '').replace(/^\s*\/\/.*$/gm, '');
  const objects = {}; // 'ServicingDeposit' or 'ServicingChange/SKIP' -> { field: { optional, type } }
  const values = {}; // 'SkipInterestRule' -> ['NEXT_PAYMENTS', ...]
  const functions = {}; // name -> [{ name, optional, type }]
  for (const m of text.matchAll(/export interface (\w+)[^{]*\{([\s\S]*?)\n\}/g)) objects[m[1]] = members(m[2]);
  for (const m of text.matchAll(/export type (\w+)\s*=/g)) {
    const from = m.index + m[0].length;
    const whole = splitTop(text.slice(from), ';')[0];
    const both = splitTop(whole, '&');
    const shared = both.length > 1 && isObject(both[0]) ? members(both[0].slice(1, -1)) : null;
    const rest = shared ? both[1].replace(/^\(|\)$/g, '') : whole;
    const parts = splitTop(rest, '|');
    const literals = parts.filter((p) => /^'[^']+'$/.test(p)).map((p) => p.slice(1, -1));
    if (literals.length) values[m[1]] = literals;
    const branches = parts.filter(isObject).map((p) => members(p.slice(1, -1)));
    if (!branches.length) continue;
    const inAll = shared ?? Object.fromEntries(Object.entries(branches[0]).filter(([k]) => branches.length > 1 && branches.every((b) => k in b)));
    if (Object.keys(inAll).length) objects[`${m[1]}/*`] = inAll;
    for (const b of branches) {
      objects[`${m[1]}/${branchName(b)}`] = Object.fromEntries(Object.entries(b).filter(([k]) => !(k in inAll)));
    }
  }
  for (const m of text.matchAll(/export declare function (\w+)\(([\s\S]*?)\):/g)) {
    functions[m[1]] = splitTop(m[2], ',').map((p) => {
      const q = p.match(/^(\w+)(\??)\s*:\s*([\s\S]+)$/);
      return { name: q[1], optional: q[2] === '?', type: q[3] };
    });
  }
  return { objects, values, functions, literalsIn };
}

const cells = (line) => line.trim().replace(/^\||\|$/g, '').split(/(?<!\\)\|/).map((c) => c.trim());
const namesIn = (cell) => [...cell.matchAll(/`([^`]+)`/g)].map((m) => m[1].replace(/^'|'$/g, ''));

/** Tables that stand under a marker such as `<!-- options: ServicingDeposit -->`. */
export function readTables(dir) {
  const tables = [];
  for (const file of fs.readdirSync(dir).filter((f) => f.endsWith('.md') && f !== 'options-a-z.md').sort()) {
    const lines = fs.readFileSync(path.join(dir, file), 'utf8').split('\n');
    lines.forEach((line, i) => {
      const m = line.match(/^<!-- (options|values|report|arguments|warnings|causes|functions)(?:: ([\w/*, ]+))? -->$/);
      if (!m) return;
      const rows = [];
      let j = i + 1;
      while (j < lines.length && !lines[j].startsWith('|')) j++;
      const head = cells(lines[j] ?? '');
      for (j += 2; j < lines.length && lines[j].startsWith('|'); j++) {
        const c = cells(lines[j]);
        rows.push({ line: j + 1, cells: c, names: namesIn(c[0]), text: lines[j] });
      }
      tables.push({ file, line: i + 1, kind: m[1], of: (m[2] ?? '').split(',').map((s) => s.trim()).filter(Boolean), head, rows });
    });
  }
  return tables;
}
