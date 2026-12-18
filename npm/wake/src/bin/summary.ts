export const RESET = '\x1b[0m'
const BOLD = '\x1b[1m'
const DIM = '\x1b[2m'

export function supportsColor(stream = process.stderr, env = process.env) {
  return stream.isTTY === true && !Object.hasOwn(env, 'NO_COLOR')
}

export function supportsTui(input = process.stdin, output = process.stderr, env = process.env) {
  return input.isTTY === true
    && output.isTTY === true
    && String(env.TERM || '').toLowerCase() !== 'dumb'
}

export function createUi(color = supportsColor(), env = process.env) {
  const trueColor = color && /^(truecolor|24bit)$/i.test(env.COLORTERM || '')
  const wrap = (indexed, rgb, text) => {
    if (!color) return String(text)
    const code = trueColor
      ? `\x1b[38;2;${rgb.join(';')}m`
      : `\x1b[38;5;${indexed}m`
    return `${code}${text}${RESET}`
  }
  return {
    color,
    accent: (text) => wrap(81, [34, 211, 238], text),
    bold: (text) => color ? `${BOLD}${text}${RESET}` : String(text),
    brand: (text) => color ? `${BOLD}${wrap(213, [217, 70, 239], text)}${RESET}` : String(text),
    dim: (text) => color ? `${DIM}${text}${RESET}` : String(text),
    error: (text) => wrap(204, [251, 113, 133], text),
    ok: (text) => wrap(114, [74, 222, 128], text),
    warn: (text) => wrap(214, [251, 191, 36], text),
  }
}

export function humanDuration(durationMs: number) {
  const milliseconds = Math.max(1, Number(durationMs) || 0)
  if (milliseconds < 1_000) return `${milliseconds.toFixed(0)}ms`
  if (milliseconds < 60_000) return `${(milliseconds / 1_000).toFixed(2)}s`
  const seconds = milliseconds / 1_000
  return `${Math.floor(seconds / 60)}m${(seconds % 60).toFixed(1)}s`
}

export function humanBytes(bytes: number) {
  const value = Number(bytes) || 0
  if (value >= 1024 * 1024) return `${(value / 1024 / 1024).toFixed(2)} MB`
  if (value >= 1024) return `${(value / 1024).toFixed(1)} KB`
  return `${value} B`
}

export function formatBanner(ui, command, currentVersion) {
  return [
    '',
    `  ${ui.warn('⚡')} ${ui.brand('WAKE')} ${ui.dim('/')} ${ui.bold(command.toUpperCase())}  ${ui.dim(`v${currentVersion}`)}`,
    '',
  ]
}

export function buildSummary(ui, result, label = 'Built', extra = '') {
  const bytes = (result.files || []).reduce((sum, file) => sum + Number(file.bytes || 0), 0)
  const lines = [
    `  ${ui.ok('✓')}  ${ui.bold(label)} ${ui.accent(`in ${humanDuration(result.durationMs)}`)}`,
    `     ${ui.accent(`${result.moduleCount} modules`)} ${ui.dim('·')} ${(result.files || []).length} ${ui.dim('files')} ${ui.dim('·')} ${ui.accent(humanBytes(bytes))}${extra}`,
  ]
  if (result.outputDir) lines.push(`     ${ui.dim('Output')}  ${ui.accent(result.outputDir)}`)
  return lines
}

export function formatGeneratorResult(ui, result, label) {
  const bytes = (result.files || []).reduce((sum, file) => sum + Number(file.bytes || 0), 0)
  return [
    `  ${ui.ok('✓')}  ${ui.bold(label)} ${ui.accent(`in ${humanDuration(result.durationMs)}`)}`,
    `     ${(result.files || []).length} ${ui.dim('files')} ${ui.dim('·')} ${ui.accent(humanBytes(bytes))}`,
    `     ${ui.dim('Output')}  ${ui.accent(result.outputFile)}`,
    '',
  ]
}
