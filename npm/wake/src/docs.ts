const slots = new Set([
  'Root', 'Layout', 'Header', 'Navigation', 'MobileNavigation', 'SearchDialog',
  'TableOfContents', 'Page', 'Demo', 'CodeBlock', 'ApiTable',
  'PageLoading', 'PageError', 'NotFound',
]);

/** Validate a partial rendering registry without evaluating its components. */
export function defineDocsUI(value: object) {
  if (!value || typeof value !== 'object' || Array.isArray(value) ||
      ![Object.prototype, null].includes(Object.getPrototypeOf(value))) {
    throw new TypeError('Wake Docs UI must be a component registry object');
  }
  const result = {};
  for (const key of Reflect.ownKeys(value)) {
    const property = Object.getOwnPropertyDescriptor(value, key);
    if (typeof key !== 'string' || !slots.has(key) || !property || !('value' in property)) {
      throw new TypeError(`Wake Docs UI: invalid slot ${String(key)}`);
    }
    const component = property.value;
    if (component === undefined) continue;
    if (typeof component !== 'function') {
      throw new TypeError(`Wake Docs UI: ${key} must be an AOT DOM function component`);
    }
    result[key] = component;
  }
  return Object.freeze(result);
}
