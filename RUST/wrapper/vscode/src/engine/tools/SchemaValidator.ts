import type { JsonSchema } from "./specs.js";

export interface SchemaValidationResult {
  ok: boolean;
  errors: string[];
}

export function validateToolInput(schema: JsonSchema | undefined, input: unknown): SchemaValidationResult {
  if (!schema || schema.type !== "object") return { ok: true, errors: [] };
  const errors: string[] = [];
  const object = input && typeof input === "object" && !Array.isArray(input) ? (input as Record<string, unknown>) : undefined;
  if (!object) return { ok: false, errors: ["input must be an object"] };
  for (const key of Array.isArray(schema.required) ? schema.required : []) {
    if (typeof key === "string" && object[key] === undefined) errors.push(`${key} is required`);
  }
  const properties = schema.properties && typeof schema.properties === "object" && !Array.isArray(schema.properties) ? (schema.properties as Record<string, JsonSchema>) : {};
  for (const [key, property] of Object.entries(properties)) {
    if (object[key] === undefined) continue;
    validateValue(object[key], property, key, errors);
  }
  return { ok: errors.length === 0, errors };
}

/**
 * Plan 125 (R-03): a one-line rendering of the schema's accepted shape, appended to rejection
 * messages. A bare "phases must be array" told the model what was wrong but not what to send, so a
 * weak model repeated the same malformed call until the iteration budget ran out. Returns "" when the
 * schema declares no properties, so callers can append it unconditionally.
 */
export function describeSchemaShape(schema: JsonSchema | undefined): string {
  if (!schema || schema.type !== "object") return "";
  const properties = schema.properties && typeof schema.properties === "object" && !Array.isArray(schema.properties) ? (schema.properties as Record<string, JsonSchema>) : {};
  const required = new Set((Array.isArray(schema.required) ? schema.required : []).filter((key): key is string => typeof key === "string"));
  const fields = Object.entries(properties).map(([key, property]) => {
    const type = typeof property.type === "string" ? property.type : "any";
    return `${key}: ${type}${required.has(key) ? " (required)" : ""}`;
  });
  return fields.length > 0 ? `Expected shape: { ${fields.join(", ")} }` : "";
}

/**
 * Plan 117 F-10: validate a single value against a property schema. Every check is opt-in — it only
 * runs when the schema explicitly declares that constraint (a `type`, `enum`, `items`, or numeric
 * bound). A schema with no constraints for a field still passes anything, so this never newly rejects
 * inputs for tools whose specs did not ask for the constraint; it only enforces what the spec states.
 * Bounded to one level of nesting (array items, object properties), which covers every current tool
 * spec without risking pathological recursion on adversarial input.
 */
function validateValue(value: unknown, schema: JsonSchema, path: string, errors: string[], depth = 0): void {
  if (typeof schema.type === "string" && !matchesType(value, schema.type)) {
    errors.push(`${path} must be ${schema.type}`);
    return; // a type mismatch makes the remaining (enum/range/items) checks meaningless
  }
  if (Array.isArray(schema.enum) && schema.enum.length > 0 && !schema.enum.some((allowed) => allowed === value)) {
    errors.push(`${path} must be one of: ${schema.enum.map((v) => JSON.stringify(v)).join(", ")}`);
  }
  if (typeof value === "number" && Number.isFinite(value)) {
    if (typeof schema.minimum === "number" && value < schema.minimum) errors.push(`${path} must be >= ${schema.minimum}`);
    if (typeof schema.maximum === "number" && value > schema.maximum) errors.push(`${path} must be <= ${schema.maximum}`);
  }
  if (typeof value === "string") {
    if (typeof schema.minLength === "number" && value.length < schema.minLength) errors.push(`${path} must have length >= ${schema.minLength}`);
    if (typeof schema.maxLength === "number" && value.length > schema.maxLength) errors.push(`${path} must have length <= ${schema.maxLength}`);
  }
  if (depth >= 2) return; // stop descending; current tool specs never nest deeper than array-of-object
  if (Array.isArray(value) && schema.items && typeof schema.items === "object" && !Array.isArray(schema.items)) {
    const itemSchema = schema.items as JsonSchema;
    value.forEach((item, index) => validateValue(item, itemSchema, `${path}[${index}]`, errors, depth + 1));
  }
  if (value && typeof value === "object" && !Array.isArray(value) && schema.type === "object" && schema.properties && typeof schema.properties === "object") {
    const nestedProps = schema.properties as Record<string, JsonSchema>;
    const obj = value as Record<string, unknown>;
    for (const req of Array.isArray(schema.required) ? schema.required : []) {
      if (typeof req === "string" && obj[req] === undefined) errors.push(`${path}.${req} is required`);
    }
    for (const [k, prop] of Object.entries(nestedProps)) {
      if (obj[k] === undefined) continue;
      validateValue(obj[k], prop, `${path}.${k}`, errors, depth + 1);
    }
  }
}

function matchesType(value: unknown, type: string): boolean {
  if (type === "array") return Array.isArray(value);
  if (type === "object") return !!value && typeof value === "object" && !Array.isArray(value);
  if (type === "number") return typeof value === "number" && Number.isFinite(value);
  if (type === "integer") return Number.isInteger(value);
  if (type === "string") return typeof value === "string";
  if (type === "boolean") return typeof value === "boolean";
  return false;
}
