// Imported by clean npm consumers before any workspace dependencies are installed.
const RUSTY_V8_RELEASE_BASE = 'https://github.com/denoland/rusty_v8/releases/download/v158.1.0'

function rustyV8Archive(name, sha256, size) {
  return Object.freeze({
    name,
    sha256,
    size,
    url: `${RUSTY_V8_RELEASE_BASE}/${name}`,
  })
}

export const PLATFORM_CONTRACTS = Object.freeze({
  '@crab-dev/wake-win32-x64-msvc': Object.freeze({
    directory: 'npm/wake-win32-x64-msvc',
    target: 'x86_64-pc-windows-msvc',
    suffix: 'win32-x64-msvc',
    cliPath: 'bin/wake.exe',
    hostPath: 'test-host/wake-test-host.exe',
    rustyV8Archive: rustyV8Archive(
      'rusty_v8_release_x86_64-pc-windows-msvc.lib.gz',
      '6eda664328789d105601de0388a136ab603c291a1ae2b77e6be99faae0b71745',
      41_460_378,
    ),
  }),
  '@crab-dev/wake-linux-x64-gnu': Object.freeze({
    directory: 'npm/wake-linux-x64-gnu',
    target: 'x86_64-unknown-linux-gnu',
    suffix: 'linux-x64-gnu',
    cliPath: 'bin/wake',
    hostPath: 'test-host/wake-test-host',
    rustyV8Archive: rustyV8Archive(
      'librusty_v8_release_x86_64-unknown-linux-gnu.a.gz',
      'c5182b69b5530da17d086a99deb595509af439cc26cc3612713087ebd75b7894',
      41_726_845,
    ),
  }),
  '@crab-dev/wake-linux-arm64-gnu': Object.freeze({
    directory: 'npm/wake-linux-arm64-gnu',
    target: 'aarch64-unknown-linux-gnu',
    suffix: 'linux-arm64-gnu',
    cliPath: 'bin/wake',
    hostPath: 'test-host/wake-test-host',
    rustyV8Archive: rustyV8Archive(
      'librusty_v8_release_aarch64-unknown-linux-gnu.a.gz',
      'cba08428385cbcd7f62e0ebd47646a65656372d6e762356f7212cb0d5dfafbe7',
      39_927_251,
    ),
  }),
  '@crab-dev/wake-darwin-x64': Object.freeze({
    directory: 'npm/wake-darwin-x64',
    target: 'x86_64-apple-darwin',
    suffix: 'darwin-x64',
    cliPath: 'bin/wake',
    hostPath: 'test-host/wake-test-host',
    rustyV8Archive: rustyV8Archive(
      'librusty_v8_release_x86_64-apple-darwin.a.gz',
      '7df8397d1e516232b0d773368c346f9d1e242bc6819a1304391d3e565708e603',
      40_877_833,
    ),
  }),
  '@crab-dev/wake-darwin-arm64': Object.freeze({
    directory: 'npm/wake-darwin-arm64',
    target: 'aarch64-apple-darwin',
    suffix: 'darwin-arm64',
    cliPath: 'bin/wake',
    hostPath: 'test-host/wake-test-host',
    rustyV8Archive: rustyV8Archive(
      'librusty_v8_release_aarch64-apple-darwin.a.gz',
      'f122dc10a7007ed2f7473c3f99abef18d728f78b12bbc110ebf3254bd5d21985',
      40_540_078,
    ),
  }),
})

const platforms = Object.values(PLATFORM_CONTRACTS)
export const platformDirectories = Object.freeze(platforms.map(({ directory }) => directory))
export const platformSuffixes = Object.freeze(platforms.map(({ suffix }) => suffix))
export const windowsHostTarget = PLATFORM_CONTRACTS['@crab-dev/wake-win32-x64-msvc'].target

export function hostPlatform(os = process.platform, arch = process.arch) {
  return platforms.find(({ suffix }) => {
    const [platform, cpu] = suffix.split('-')
    return platform === os && cpu === arch
  })
}

// Applies to PR builds too. A standalone Wake binary here would duplicate the engine.
export const launcherMaxBytes = 1024 * 1024

export function assertLauncherSize(bytes) {
  if (!Number.isSafeInteger(bytes) || bytes <= 0 || bytes > launcherMaxBytes) {
    throw new Error(`Expected a native launcher between 1 byte and 1 MiB, received ${bytes} bytes`)
  }
}

export function nativeProfile(value = 'release') {
  if (value !== 'release' && value !== 'distribution') throw new Error('Expected --profile release or distribution')
  return value
}
