// Render the exclusive thread CPU samples from the stage-profile example.
// A task crossing threads inherits its current operation, not a native stack.
import { readFileSync } from 'node:fs'
import { resolve } from 'node:path'
import { fileURLToPath } from 'node:url'

function frame(name) {
  return { name, ns: 0, children: new Map() }
}

export function renderProfile(log, scenario) {
  const root = frame('CPU')
  let depth = 0
  for (const line of log.split(/\r?\n/)) {
    const match = /^folded ([\w-]+) \d+ ([\w;-]+) (\d+)$/.exec(line)
    if (!match || match[1] !== scenario) continue
    const path = match[2].split(';')
    const ns = Number(match[3])
    depth = Math.max(depth, path.length)
    let node = root
    node.ns += ns
    for (const name of path) {
      if (!node.children.has(name)) node.children.set(name, frame(name))
      node = node.children.get(name)
      node.ns += ns
    }
  }
  if (!root.ns) throw new Error('no samples for ' + scenario)
  const height = 92 + 34 * (depth + 1)
  const svg = [
    `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 1248 ${height}" font-family="monospace">`,
    '<rect width="100%" height="100%" fill="#141c2c"/>',
    `<text x="24" y="32" font-size="18" fill="#fff">Wake / ${scenario} / instrumented thread CPU</text>`,
    '<text x="24" y="54" font-size="12" fill="#bcc9df">Width = inclusive CPU time. Hover a frame for details. Worker stacks start at the inherited operation.</text>',
  ]
  function draw(node, x, level) {
    const width = 1200 * node.ns / root.ns
    const label = node.name + ' · ' + (node.ns / 1e6).toFixed(3) + ' ms'
    const text = width > label.length * 8 ? label : width > node.name.length * 8 ? node.name : ''
    const hue = (level * 18 + node.name.length * 3) % 58
    svg.push(`<g transform="translate(${x} ${height - 52 - level * 34})"><title>${label}</title>`,
      `<rect width="${width}" height="32" rx="3" fill="hsl(${hue},82%,69%)" stroke="#141c2c"/>`,
      `<text x="4" y="20" font-size="12" fill="#132036">${text}</text></g>`)
    for (const child of [...node.children.values()].sort((a, b) => b.ns - a.ns)) {
      draw(child, x, level + 1)
      x += 1200 * child.ns / root.ns
    }
  }
  draw(root, 24, 0)
  return [...svg, '</svg>'].join('\n')
}

if (process.argv[1] && resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  console.log(renderProfile(readFileSync(process.argv[2], 'utf8'), process.argv[3] ?? 'cold'))
}
