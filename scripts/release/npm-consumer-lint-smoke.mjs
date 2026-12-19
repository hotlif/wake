import { spawnSync } from 'node:child_process'
import { copyFileSync, mkdirSync, mkdtempSync, rmSync, statSync, writeFileSync } from 'node:fs'
import { join } from 'node:path'
import { isDeepStrictEqual } from 'node:util'
import { assertLauncherSize, hostPlatform } from '../shared/native-platforms.mjs'

export function consumerEnvironment() {
  const env = { ...process.env }
  for (const key of ['NODE_OPTIONS', 'NODE_PATH', 'npm_execpath', 'WAKE_NATIVE_PATH', 'WAKE_CLI_PATH', 'WAKE_TEST_HOST_PATH', 'WAKE_LAUNCHER_PID']) {
    delete env[key]
  }
  return env
}

export function assertUnixTestHostMode(mode) {
  if ((mode & 0o111) !== 0o111) {
    throw new Error(`Installed Unix test host must have owner, group and other executable bits; found ${
      (mode & 0o777).toString(8)
    }`)
  }
}

export function checkInstalledTestHost(project, platformPackage, hostPlatform = process.platform) {
  const hostName = hostPlatform === 'win32' ? 'wake-test-host.exe' : 'wake-test-host'
  const path = join(project, 'node_modules', platformPackage, 'test-host', hostName)
  const host = statSync(path)
  if (!host.isFile()) throw new Error(`Installed test host is not a file: ${path}`)
  if (hostPlatform !== 'win32') assertUnixTestHostMode(host.mode)
}

function run(command, args, project, label) {
  const result = spawnSync(command, args, {
    cwd: project,
    env: consumerEnvironment(),
    encoding: 'utf8',
    windowsHide: true,
  })
  if (result.error) throw new Error(`${label} failed to start: ${result.error.message}`)
  if (result.signal) throw new Error(`${label} ended with signal ${result.signal}`)
  return result
}

export function assertMissingEngine({ status, stdout, stderr }, engine) {
  if (status !== 2 || stdout !== '' || !stderr.includes('WAKE_CLI_ENGINE') || !stderr.includes(engine)) {
    throw new Error(`Expected WAKE_CLI_ENGINE for missing ${engine}, received exit ${status}: ${stdout} ${stderr}`)
  }
}

export function checkInstalledCli(project, platformPackage, launcher) {
  const { cliPath, suffix } = hostPlatform()
  const path = join(project, 'node_modules', platformPackage, cliPath)
  const cli = statSync(path)
  assertLauncherSize(cli.size)
  if (!cli.isFile() || (process.platform !== 'win32' && (cli.mode & 0o111) !== 0o111)) {
    throw new Error(`Installed CLI must be executable: ${path}`)
  }
  writeFileSync(join(project, 'cli-smoke.ts'), 'export const answer: number = 42\n')
  const args = ['parse', 'cli-smoke.ts', '--format', 'json']
  const native = run(path, args, project, 'Native CLI')
  const launched = run(process.execPath, [launcher, ...args], project, 'npm launcher')
  if (native.status !== 0 || launched.status !== 0 || native.stdout !== launched.stdout ||
      JSON.parse(native.stdout).diagnostics.length !== 0) {
    throw new Error(`Installed CLI and npm launcher must parse the same TypeScript input: ${native.stderr} ${launched.stderr}`)
  }
  // Keep the installed engine intact for Node API, watch and browser checks.
  const isolated = mkdtempSync(join(project, 'isolated launcher-'))
  try {
    mkdirSync(join(isolated, 'bin'))
    const copy = join(isolated, cliPath)
    copyFileSync(path, copy)
    assertMissingEngine(run(copy, ['--version'], project, 'Isolated launcher'), `wake.${suffix}.node`)
  } finally {
    rmSync(isolated, { recursive: true, force: true })
  }
}

function parseLintResult(runResult, expectedStatus, label) {
  if (runResult.status !== expectedStatus) {
    throw new Error(`${label} lint smoke exited ${runResult.status}; expected ${expectedStatus}: ${runResult.stderr}`)
  }
  let result
  try {
    result = JSON.parse(runResult.stdout)
  } catch (error) {
    throw new Error(`${label} lint smoke did not return JSON: ${error.message}`)
  }
  const diagnostics = result.files?.flatMap(file => file.diagnostics ?? [])
  if (result.exitCode !== 1 || result.errorCount !== 1 || diagnostics?.length !== 1
    || diagnostics[0].code !== 'js/no-debugger') {
    throw new Error(`${label} lint smoke did not report the expected js/no-debugger error: ${runResult.stdout}`)
  }
  return diagnostics[0]
}

export function runInstalledLintSmoke(project, wakeCli) {
  writeFileSync(join(project, 'lint-smoke.js'), 'debugger;\n')
  const cli = parseLintResult(run(process.execPath, [
    wakeCli, 'lint', '--root', project, 'lint-smoke.js', '--format', 'json',
    '--rule', 'js/no-debugger=error',
  ], project, 'CLI'), 1, 'CLI')
  const options = "{root:process.cwd(),paths:['lint-smoke.js'],rules:{'js/no-debugger':'error'}}"
  const commonjs = parseLintResult(run(process.execPath, ['-e', [
    "const {lint}=require('@crab-dev/wake')",
    `lint(${options}).then(result=>process.stdout.write(JSON.stringify(result))).catch(error=>{console.error(error);process.exitCode=1})`,
  ].join(';')], project, 'CommonJS'), 0, 'CommonJS')
  const esm = parseLintResult(run(process.execPath, ['--input-type=module', '-e', [
    "const {lint}=await import('@crab-dev/wake')",
    `const result=await lint(${options})`,
    'process.stdout.write(JSON.stringify(result))',
  ].join(';')], project, 'ESM'), 0, 'ESM')
  if (!isDeepStrictEqual(commonjs, cli) || !isDeepStrictEqual(esm, cli)) {
    throw new Error('CLI, CommonJS and ESM lint smoke diagnostics differ')
  }
}
