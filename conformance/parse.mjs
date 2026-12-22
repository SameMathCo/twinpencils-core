export const limit = 65536;

// Parser diagnostics describe the problem without echoing file contents.
export class JsonFileError extends Error {}

// Both the CLI and browser read bytes. Count the full file (including a BOM)
// and never let a decoder replace malformed input with a different character.
export function parseBytes(bytes) {
  if (bytes.byteLength > limit) throw new JsonFileError('File exceeds 64 KiB');
  let text;
  try {
    text = new TextDecoder('utf-8', { fatal: true }).decode(bytes);
  } catch {
    throw new JsonFileError('Invalid UTF-8');
  }
  return parseFile(text);
}

// JSON.parse alone loses duplicate keys and may silently round a fractional cent.
// These files use a smaller transport profile than the decoded calculation contract.
export function parseFile(text) {
  if (new TextEncoder().encode(text).byteLength > limit) throw new JsonFileError('File exceeds 64 KiB');
  let value;
  try {
    value = JSON.parse(text);
  } catch {
    throw new JsonFileError('Invalid JSON syntax');
  }
  const stack = [];
  const tokens = /"(?:\\.|[^"\\])*"\s*:?|[{}\[\]]|-?\d+(?:\.\d+)?(?:[eE][+-]?\d+)?/g;
  for (const match of text.matchAll(tokens)) {
    const [token] = match;
    if (token === '{' || token === '[') {
      if (stack.length >= 12) throw new JsonFileError('Too many nested containers');
      stack.push(new Set());
    } else if (token === '}' || token === ']') {
      stack.pop();
    } else if (token.startsWith('"')) {
      if (!token.endsWith(':')) continue;
      const key = JSON.parse(token.slice(0, -1));
      const keys = stack.at(-1);
      if (keys.has(key)) throw new JsonFileError('Duplicate JSON key');
      keys.add(key);
    } else if (!/^-?\d+$/.test(token)) {
      throw new JsonFileError('Decimal or exponent at offset ' + match.index + '. Use integer literals only');
    } else if (!Number.isSafeInteger(Number(token))) {
      throw new JsonFileError('Integer outside safe range at offset ' + match.index);
    }
  }
  return value;
}
