import { createRequire } from 'node:module'
import { writeFile } from 'node:fs/promises'
import { resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

import { getDefaultCSSDataProvider } from 'vscode-css-languageservice'

// Use the same pinned data as the VS Code CSS service. No JS runs in the server.
const require = createRequire(import.meta.url)
const data = name => require(resolve(require.resolve('vscode-css-languageservice'), '..', 'languageFacts', name))
const { colors, colorKeywords, colorFunctions } = data('colors')
const builtin = data('builtinData')
const provider = getDefaultCSSDataProvider()
const browsers = { C: 'Chrome', CA: 'Chrome Android', FF: 'Firefox', FFA: 'Firefox Android',
  S: 'Safari', SM: 'Safari iOS', E: 'Edge', O: 'Opera', IE: 'IE' }
function browserLabel(code) {
  const start = [...code].findIndex(c => c >= '0' && c <= '9')
  const browser = browsers[code.slice(0, start)]
  return browser ? browser + ' ' + code.slice(start) : code
}
const text = value => typeof value === 'string' ? value : value?.value ?? ''
const facts = {
  source: 'MDN data via vscode-css-languageservice',
  sourceRevision: 'vscode-css-languageservice@6.3.10',
  properties: provider.provideProperties()
    .map(property => ({
      name: property.name,
      description: text(property.description),
      values: (property.values ?? []).map(value => value.name),
    }))
    .sort((left, right) => left.name.localeCompare(right.name)),
  restrictions: Object.fromEntries(provider.provideProperties()
    .filter(p => p.restrictions?.length)
    .map(p => [p.name, p.restrictions.map(r => r === 'positon' ? 'position' : r)])),
  browsers: Object.fromEntries(provider.provideProperties()
    .filter(p => p.browsers?.length)
    .map(p => [p.name, p.browsers.map(browserLabel).join(', ')])),
  colors: [...Object.keys(colors), ...Object.keys(colorKeywords)],
  colorFunctions: Object.fromEntries(colorFunctions.map(f => [f.label + '()', f.insertText])),
  units: builtin.units,
  keywords: {
    color: colorFunctions.map(f => f.label + '()'),
    image: Object.keys(builtin.imageFunctions),
    'timing-function': Object.keys(builtin.transitionTimingFunctions),
    'line-style': Object.keys(builtin.lineStyleKeywords),
    'line-width': builtin.lineWidthKeywords,
    position: Object.keys(builtin.positionKeywords),
    repeat: Object.keys(builtin.repeatStyleKeywords),
    shape: Object.keys(builtin.basicShapeFunctions),
    box: Object.keys(builtin.boxKeywords),
    'geometry-box': Object.keys(builtin.geometryBoxKeywords),
  },
  atRules: provider.provideAtDirectives().map(value => value.name).sort(),
  pseudos: [
    ...provider.providePseudoClasses().map(value => value.name),
    ...provider.providePseudoElements().map(value => value.name),
  ].sort(),
}
const output = resolve(
  fileURLToPath(new URL('../../..', import.meta.url)),
  'crates/wake_css_language/data/css-facts.json',
)
await writeFile(output, `${JSON.stringify(facts, null, 2)}\n`)
console.log(`Updated ${facts.properties.length} CSS properties in ${output}`)
