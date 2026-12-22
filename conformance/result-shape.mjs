// Structural checks for the bundled validation-result.v1 only. The schema is fixed
// at import time. No caller-provided schemas, reference resolution or code generation.
import schema from '../contracts/validation-result/v1/result.schema.json' with { type: 'json' };

const [calculation, rejection] = schema.oneOf;
const codes = new Map(rejection.oneOf.map(({ properties }) => [properties.status.const, properties.code.enum]));
const pointer = (key) => key.replaceAll('~', '~0').replaceAll('/', '~1');

function checkObject(value, shape, path) {
  if (value === null || typeof value !== 'object' || Array.isArray(value))
    return { path, reason: 'Expected an object' };
  for (const key of shape.required) {
    const child = path + '/' + key;
    if (!Object.hasOwn(value, key)) return { path: child, reason: 'Missing required field' };
    const issue = checkField(value[key], shape.properties[key], child);
    if (issue) return issue;
  }
  for (const key of Object.keys(value)) {
    if (!Object.hasOwn(shape.properties, key)) return { path: path + '/' + pointer(key), reason: 'Unexpected field' };
  }
}

// In this result schema the only field unions are nullable change and paymentId.
function checkField(value, field, path) {
  if (field.oneOf) return value === null ? undefined : checkField(value, field.oneOf[1], path);
  if (field.$ref) field = schema.definitions[field.$ref.split('/').at(-1)];
  if (Object.hasOwn(field, 'const')) {
    if (value !== field.const) return { path, reason: 'Expected ' + field.const };
    return;
  }
  switch (field.type) {
    case 'object':
      return checkObject(value, field, path);
    case 'array':
      if (!Array.isArray(value) || value.length < field.minItems || value.length > field.maxItems)
        return { path, reason: 'Expected ' + field.minItems + ' to ' + field.maxItems + ' schedule rows' };
      for (const [index, row] of value.entries()) {
        const issue = checkField(row, field.items, path + '/' + index);
        if (issue) return issue;
      }
      return;
    case 'integer':
      if (!Number.isSafeInteger(value) || value < field.minimum || value > field.maximum)
        return { path, reason: 'Expected an integer from ' + field.minimum + ' to ' + field.maximum };
      return;
    case 'string':
      if (typeof value !== 'string' || (field.pattern && !new RegExp(field.pattern).test(value)))
        return { path, reason: 'Invalid string or format' };
      if (field.format === 'date') {
        const date = new Date(value + 'T00:00:00Z');
        if (!Number.isFinite(date.getTime()) || date.toISOString().slice(0, 10) !== value)
          return { path, reason: 'Invalid calendar date' };
      }
      return;
    default:
      throw new Error('Unsupported field in the bundled result schema');
  }
}

// Agreement on arithmetic, balances, ordering and event positions is checked
// against the worked example, never inferred from the shape alone.
export function resultIssue(value) {
  if (value?.status === calculation.properties.status.const) return checkObject(value, calculation, '');
  if (!codes.has(value?.status)) return { path: '/status', reason: 'Missing or unknown result status' };
  const issue = checkObject(value, rejection, '');
  if (issue) return issue;
  if (!codes.get(value.status).includes(value.code))
    return { path: '/code', reason: 'Code does not belong to this status' };
}
