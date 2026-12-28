import { appendFileSync } from 'node:fs'
import { nativeTypeScript } from '../shared/native-typescript.mjs'

const output = nativeTypeScript('@typescript/native')
const mode = process.argv.slice(2)
if (mode.length === 0 || mode[0] === '--print') {
  console.log(output)
} else if (mode.length === 1 && mode[0] === '--github-env') {
  if (!process.env.GITHUB_ENV) throw new Error('--github-env requires GITHUB_ENV')
  appendFileSync(process.env.GITHUB_ENV, `WAKE_LINT_TYPESCRIPT_EXE=${output}${String.fromCharCode(10)}`)
  console.log(`Selected native TypeScript compiler: ${output}`)
} else {
  throw new Error('Usage: node scripts/lint/find-native-typescript.mjs [--print|--github-env]')
}
