#!/usr/bin/env node
// CI/offline gate: Verify every relative markdown link and every GitHub #heading-anchor across
// the repository and all 5 unpacked tarballs (rust-core, rust-wasm, rust-cli, npm-core, npm-specs).
// Node 20+ compatible. Read-only (writes nothing).
import assert from 'node:assert/strict';
import fs from 'node:fs';
import path from 'node:path';

function parseArgs(argv) {
  const out = {};
  for (let i = 0; i < argv.length; i++) {
    if (argv[i].startsWith('--') && i + 1 < argv.length) {
      out[argv[i].slice(2)] = argv[++i];
    }
  }
  return out;
}

const args = parseArgs(process.argv.slice(2));
const repoDir = path.resolve(args.repo || '.');
const unpackedDir = args.unpacked ? path.resolve(args.unpacked) : null;
assert(unpackedDir, 'Usage: node scripts/ci/test-doc-links.mjs --repo <dir> --unpacked <dir>');

function githubSlug(heading) {
  return heading
    .trim()
    .toLowerCase()
    .replace(/[`*_~]/g, '')
    .replace(/[^\p{L}\p{N}\s-]/gu, '')
    .replace(/ /g, '-');
}

function extractAnchors(mdText) {
  const anchors = new Set();
  const counts = new Map();
  let inFence = false;
  for (const line of mdText.split('\n')) {
    if (/^\s*```/.test(line)) {
      inFence = !inFence;
      continue;
    }
    if (inFence) continue;
    const m = line.match(/^#{1,6}\s+(.+?)\s*#*$/);
    if (!m) continue;
    const base = githubSlug(m[1]);
    const n = counts.get(base) || 0;
    counts.set(base, n + 1);
    anchors.add(n === 0 ? base : `${base}-${n}`);
  }
  return anchors;
}

function walkDocs(dir, out = []) {
  for (const entry of fs.readdirSync(dir, { withFileTypes: true })) {
    const full = path.join(dir, entry.name);
    if (entry.isDirectory()) {
      if (entry.name === 'target' || entry.name === 'node_modules' || entry.name === '.git' || entry.name === 'dist') {
        continue;
      }
      walkDocs(full, out);
    } else if (entry.isFile() && /\.(md|txt)$/i.test(entry.name)) {
      out.push(full);
    }
  }
  return out;
}

const roots = [
  ['public-core-repo', repoDir],
  ['tarball:rust-core', path.join(unpackedDir, 'rust-core')],
  ['tarball:rust-wasm', path.join(unpackedDir, 'rust-wasm')],
  ['tarball:rust-cli', path.join(unpackedDir, 'rust-cli')],
  ['tarball:npm-core', path.join(unpackedDir, 'npm-core')],
  ['tarball:npm-specs', path.join(unpackedDir, 'npm-specs')],
];

const broken = [];
let filesChecked = 0;
let linksChecked = 0;
let anchorsChecked = 0;

for (const [label, rootDir] of roots) {
  assert.ok(fs.existsSync(rootDir), `Missing root: ${rootDir}`);
  const resolvedRoot = path.resolve(rootDir);
  for (const file of walkDocs(resolvedRoot)) {
    filesChecked++;
    const text = fs.readFileSync(file, 'utf8');
    const stripped = text.replace(/```[\s\S]*?```/g, '');
    for (const m of stripped.matchAll(/\[[^\]]*\]\(([^)]+)\)/g)) {
      const rawHref = m[1].trim().split(/\s+/)[0];
      if (!rawHref || /^(https?:|mailto:|#)/i.test(rawHref)) continue;
      linksChecked++;
      const [relPath, frag] = rawHref.split('#');
      const target = path.resolve(path.dirname(file), relPath);
      const relToRoot = path.relative(resolvedRoot, target);
      if (relToRoot.startsWith('..') || path.isAbsolute(relToRoot)) {
        broken.push({ scope: label, file: path.relative(resolvedRoot, file), href: rawHref, reason: 'ESCAPES_PACKAGE_ROOT' });
        continue;
      }
      if (!fs.existsSync(target)) {
        broken.push({ scope: label, file: path.relative(resolvedRoot, file), href: rawHref, reason: 'TARGET_NOT_FOUND' });
        continue;
      }
      if (frag) {
        anchorsChecked++;
        const anchors = extractAnchors(fs.readFileSync(target, 'utf8'));
        if (!anchors.has(frag)) {
          broken.push({
            scope: label,
            file: path.relative(resolvedRoot, file),
            href: rawHref,
            reason: `ANCHOR_NOT_FOUND (available: ${[...anchors].join(', ')})`,
          });
        }
      }
    }
  }
}

assert.deepEqual(broken, [], `Found ${broken.length} broken doc link(s):\n${JSON.stringify(broken, null, 2)}`);

console.log(
  JSON.stringify(
    {
      test: 'test-doc-links',
      status: 'PASS',
      scopesChecked: roots.length,
      filesChecked,
      relativeLinksChecked: linksChecked,
      headingAnchorsChecked: anchorsChecked,
      brokenLinks: 0,
    },
    null,
    2,
  ),
);
