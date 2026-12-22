import { readFileSync, readdirSync, statSync } from 'node:fs';
import { JsonFileError, limit, parseBytes } from './parse.mjs';
export { JsonFileError, parseFile } from './parse.mjs';

const corpus = new URL('../reference-data/installments/v1/', import.meta.url);

export function readJson(path) {
  let bytes;
  try {
    const stat = statSync(path);
    if (!stat.isFile()) throw new JsonFileError('Expected a regular JSON file');
    if (stat.size > limit) throw new JsonFileError('File exceeds 64 KiB');
    bytes = readFileSync(path);
  } catch (error) {
    if (error instanceof JsonFileError) throw error;
    throw new JsonFileError(error.code === 'ENOENT' ? 'File not found' : 'Cannot read file');
  }
  return parseBytes(bytes);
}

export function referencePath(folder, id) {
  if (
    !['inputs', 'expected', 'reports'].includes(folder) ||
    typeof id !== 'string' ||
    !/^[a-z][a-z0-9-]{0,47}$/.test(id)
  ) {
    throw new Error('Invalid case identifier');
  }
  return new URL(folder + '/' + id + '.json', corpus);
}

export function referenceFile(folder, id) {
  return readJson(referencePath(folder, id));
}

export function caseIds() {
  const files = readdirSync(new URL('inputs/', corpus))
    .filter((file) => file.endsWith('.json'))
    .sort();
  if (files.length === 0) throw new Error('Empty corpus');
  return files.map((file) => file.slice(0, -5));
}
