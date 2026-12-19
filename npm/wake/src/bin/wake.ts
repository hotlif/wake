#!/usr/bin/env node

import { spawn } from 'node:child_process'
import { constants } from 'node:os'
import { cliPaths } from '../loader.js'

function launch() {
  const { cli, host } = cliPaths()
  const env = { ...process.env }
  if (host) env.WAKE_TEST_HOST_PATH ||= host
  const windows = process.platform === 'win32'
  if (windows) env.WAKE_LAUNCHER_PID = String(process.pid)

  const child = spawn(cli, process.argv.slice(2), { stdio: 'inherit', env })
  // Windows sends console interrupts to the whole group. Re-sending SIGINT
  // with child.kill() would forcibly terminate Wake before terminal cleanup.
  const interrupt = () => { if (!windows) child.kill('SIGINT') }
  const terminate = () => { child.kill('SIGTERM') }
  process.on('SIGINT', interrupt)
  process.on('SIGTERM', terminate)
  child.once('error', reportFailure)
  child.once('close', (code, signal) => {
    process.off('SIGINT', interrupt)
    process.off('SIGTERM', terminate)
    if (code !== null && code >= 0) process.exitCode = code
    else if (signal) process.exitCode = 128 + constants.signals[signal]
  })
}

function reportFailure(error: NodeJS.ErrnoException) {
  console.error(`wake: ${error.code || 'WAKE_CLI'}: ${error.message}`)
  process.exitCode = 2
}

try {
  launch()
} catch (error) {
  reportFailure(error)
}
