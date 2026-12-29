import { createHash } from 'node:crypto'
import { readFileSync, statSync } from 'node:fs'
import { resolve } from 'node:path'
import { PLATFORM_CONTRACTS } from './native-platforms.mjs'
import { readTestRuntimeSources } from './test-runtime-sources.mjs'

export const MEBIBYTE = 1024 * 1024
export const PLATFORM_PACKED_WARNING = 56 * MEBIBYTE
export const PLATFORM_PACKED_LIMIT = 64 * MEBIBYTE
export const PLATFORM_UNPACKED_LIMIT = 192 * MEBIBYTE

export const NATIVE_MANIFEST_FILE = 'native-manifest.json'
export const NATIVE_SBOM_FILE = 'sbom.spdx.json'
export const THIRD_PARTY_LICENSE_FILE = 'THIRD_PARTY_LICENSES.txt'

export function sha256(value) {
  return createHash('sha256').update(value).digest('hex')
}

export function sha256File(path) {
  return sha256(readFileSync(path))
}

export function platformContract(packageName) {
  const contract = PLATFORM_CONTRACTS[packageName]
  if (!contract) throw new Error(`Unsupported native package ${packageName}`)
  return contract
}

export function readEngineProvenance(root, contract) {
  const testRuntimeSources = readTestRuntimeSources(root)
  const runtimeCrate = (name) => {
    const provenance = testRuntimeSources.rustCrates.find((entry) => entry.name === name)
    return Object.freeze({
      name,
      version: provenance.version,
      license: provenance.license,
      crateSha256: provenance.checksum,
      vcsCommit: provenance.vcsCommit ?? null,
    })
  }
  const denoCore = runtimeCrate('deno_core')
  const denoV8 = runtimeCrate('deno_v8')
  const rustyV8 = runtimeCrate('v8')
  if (
    testRuntimeSources.engine?.denoRelease !== '2.9.9' ||
    testRuntimeSources.engine?.v8Version !== '15.8.62.23' ||
    !/^[0-9a-f]{40}$/.test(denoCore.vcsCommit ?? '') ||
    denoV8.vcsCommit !== denoCore.vcsCommit
  ) {
    throw new Error('Deno/V8 release and crate VCS provenance require an audited update')
  }
  if (rustyV8.version !== '158.1.0') {
    throw new Error(
      `Rusty V8 ${rustyV8.version} requires an audited provenance update`,
    )
  }

  return Object.freeze({
    runtime: 'V8',
    deno: Object.freeze({
      version: testRuntimeSources.engine?.denoRelease,
      commit: denoCore.vcsCommit,
    }),
    crates: Object.freeze({
      denoCore,
      denoV8,
      rustyV8: Object.freeze({
        ...rustyV8,
        prebuiltArchive: contract.rustyV8Archive,
      }),
    }),
    v8: Object.freeze({
      version: testRuntimeSources.engine?.v8Version,
      license: 'BSD-3-Clause',
    }),
  })
}

export function artifactRecord(kind, relativePath, absolutePath) {
  return Object.freeze({
    kind,
    path: relativePath.replaceAll('\\', '/'),
    size: statSync(absolutePath).size,
    sha256: sha256File(absolutePath),
  })
}

export function verifyRustyV8Archive(path, contract) {
  const archive = contract.rustyV8Archive
  const actualSize = statSync(path).size
  if (actualSize !== archive.size) {
    throw new Error(
      `${archive.name} size ${actualSize} does not match pinned size ${archive.size}`,
    )
  }
  const actualSha256 = sha256File(path)
  if (actualSha256 !== archive.sha256) {
    throw new Error(
      `${archive.name} SHA-256 ${actualSha256} does not match pinned ${archive.sha256}`,
    )
  }
  return archive
}

export function computeNativeBuildId({
  packageName,
  version,
  target,
  artifacts,
  engine,
}) {
  const identity = [
    'wake-native-build-id-v1',
    packageName,
    version,
    target,
    ...artifacts
      .slice()
      .sort((left, right) => left.path.localeCompare(right.path))
      .flatMap((artifact) => [
        artifact.kind,
        artifact.path,
        String(artifact.size),
        artifact.sha256,
      ]),
    engine.runtime,
    engine.deno.version,
    engine.deno.commit,
    engine.crates.denoCore.version,
    engine.crates.denoCore.crateSha256,
    engine.crates.denoV8.version,
    engine.crates.denoV8.crateSha256,
    engine.crates.rustyV8.version,
    engine.crates.rustyV8.crateSha256,
    engine.crates.rustyV8.prebuiltArchive.name,
    engine.crates.rustyV8.prebuiltArchive.sha256,
    String(engine.crates.rustyV8.prebuiltArchive.size),
    engine.v8.version,
  ].join('\n')
  return `sha256:${sha256(identity)}`
}

export function createNativeManifest({
  packageManifest,
  contract,
  artifacts,
  engine,
}) {
  const buildId = computeNativeBuildId({
    packageName: packageManifest.name,
    version: packageManifest.version,
    target: contract.target,
    artifacts,
    engine,
  })
  return {
    schemaVersion: 1,
    package: {
      name: packageManifest.name,
      version: packageManifest.version,
      target: contract.target,
    },
    build: {
      id: buildId,
      algorithm: 'sha256-v1',
    },
    artifacts,
    engine,
    browser: {
      bundled: false,
      runtimeDownload: false,
      selection: 'explicit-path-or-system-discovery',
    },
  }
}

function spdxId(value) {
  return value.replace(/[^A-Za-z0-9.-]+/g, '-')
}

function spdxPackage({
  name,
  version,
  license,
  downloadLocation,
  checksum,
  checksumAlgorithm = 'SHA256',
}) {
  return {
    name,
    SPDXID: `SPDXRef-Package-${spdxId(name)}`,
    versionInfo: version,
    downloadLocation,
    filesAnalyzed: false,
    licenseConcluded: license,
    licenseDeclared: license,
    copyrightText: 'NOASSERTION',
    ...(checksum
      ? { checksums: [{ algorithm: checksumAlgorithm, checksumValue: checksum }] }
      : {}),
  }
}

function spdxFile(artifact) {
  return {
    fileName: `./${artifact.path}`,
    SPDXID: `SPDXRef-File-${spdxId(artifact.path)}`,
    checksums: [{ algorithm: 'SHA256', checksumValue: artifact.sha256 }],
    licenseConcluded: 'NOASSERTION',
    copyrightText: 'NOASSERTION',
  }
}

export function createNativeSbom(nativeManifest, created) {
  const buildHash = nativeManifest.build.id.slice('sha256:'.length)
  const engine = nativeManifest.engine
  const wakePackage = spdxPackage({
    name: nativeManifest.package.name,
    version: nativeManifest.package.version,
    license: 'MIT',
    downloadLocation: 'NOASSERTION',
  })
  const denoCore = spdxPackage({
    name: engine.crates.denoCore.name,
    version: engine.crates.denoCore.version,
    license: engine.crates.denoCore.license,
    downloadLocation: `https://crates.io/api/v1/crates/deno_core/${engine.crates.denoCore.version}/download`,
    checksum: engine.crates.denoCore.crateSha256,
  })
  const denoV8 = spdxPackage({
    name: engine.crates.denoV8.name,
    version: engine.crates.denoV8.version,
    license: engine.crates.denoV8.license,
    downloadLocation: `https://crates.io/api/v1/crates/deno_v8/${engine.crates.denoV8.version}/download`,
    checksum: engine.crates.denoV8.crateSha256,
  })
  const rustyV8 = spdxPackage({
    name: 'rusty_v8',
    version: engine.crates.rustyV8.version,
    license: engine.crates.rustyV8.license,
    downloadLocation: `https://crates.io/api/v1/crates/v8/${engine.crates.rustyV8.version}/download`,
    checksum: engine.crates.rustyV8.crateSha256,
  })
  const rustyV8Archive = spdxPackage({
    name: `rusty_v8-prebuilt-${nativeManifest.package.target}`,
    version: engine.crates.rustyV8.version,
    license: 'MIT AND BSD-3-Clause',
    downloadLocation: engine.crates.rustyV8.prebuiltArchive.url,
    checksum: engine.crates.rustyV8.prebuiltArchive.sha256,
  })
  const v8 = spdxPackage({
    name: 'V8',
    version: engine.v8.version,
    license: engine.v8.license,
    downloadLocation: 'https://chromium.googlesource.com/v8/v8',
  })
  const packages = [
    wakePackage,
    denoCore,
    denoV8,
    rustyV8,
    rustyV8Archive,
    v8,
  ]
  const files = nativeManifest.artifacts.map(spdxFile)
  return {
    spdxVersion: 'SPDX-2.3',
    dataLicense: 'CC0-1.0',
    SPDXID: 'SPDXRef-DOCUMENT',
    name: `${nativeManifest.package.name}-${nativeManifest.package.version}-native`,
    documentNamespace: `https://github.com/hotlif/wake/sbom/${spdxId(nativeManifest.package.name)}/${nativeManifest.package.version}/${buildHash}`,
    creationInfo: {
      created,
      creators: ['Tool: Wake native package staging v1'],
    },
    packages,
    files,
    relationships: [
      {
        spdxElementId: 'SPDXRef-DOCUMENT',
        relationshipType: 'DESCRIBES',
        relatedSpdxElement: wakePackage.SPDXID,
      },
      ...packages.slice(1).map((dependency) => ({
        spdxElementId: wakePackage.SPDXID,
        relationshipType: 'DEPENDS_ON',
        relatedSpdxElement: dependency.SPDXID,
      })),
      ...files.map((file) => ({
        spdxElementId: wakePackage.SPDXID,
        relationshipType: 'CONTAINS',
        relatedSpdxElement: file.SPDXID,
      })),
      {
        spdxElementId: denoCore.SPDXID,
        relationshipType: 'DEPENDS_ON',
        relatedSpdxElement: denoV8.SPDXID,
      },
      {
        spdxElementId: denoV8.SPDXID,
        relationshipType: 'DEPENDS_ON',
        relatedSpdxElement: rustyV8.SPDXID,
      },
      {
        spdxElementId: rustyV8.SPDXID,
        relationshipType: 'DEPENDS_ON',
        relatedSpdxElement: v8.SPDXID,
      },
      {
        spdxElementId: rustyV8Archive.SPDXID,
        relationshipType: 'GENERATED_FROM',
        relatedSpdxElement: rustyV8.SPDXID,
      },
      {
        spdxElementId: rustyV8Archive.SPDXID,
        relationshipType: 'GENERATED_FROM',
        relatedSpdxElement: v8.SPDXID,
      },
    ],
  }
}

const DENO_LICENSE = `MIT License

Copyright 2018-2026 the Deno authors

Permission is hereby granted, free of charge, to any person obtaining a copy of
this software and associated documentation files (the "Software"), to deal in
the Software without restriction, including without limitation the rights to
use, copy, modify, merge, publish, distribute, sublicense, and/or sell copies of
the Software, and to permit persons to whom the Software is furnished to do so,
subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.`

const V8_LICENSE = `Copyright 2014 the V8 project authors. All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

* Redistributions of source code must retain the above copyright notice,
  this list of conditions and the following disclaimer.
* Redistributions in binary form must reproduce the above copyright notice,
  this list of conditions and the following disclaimer in the documentation
  and/or other materials provided with the distribution.
* Neither the name of Google Inc. nor the names of its contributors may be
  used to endorse or promote products derived from this software without
  specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS"
AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE
IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE
ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT OWNER OR CONTRIBUTORS BE
LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR
CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF
SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR PROFITS; OR BUSINESS
INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF LIABILITY, WHETHER IN
CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING NEGLIGENCE OR OTHERWISE)
ARISING IN ANY WAY OUT OF THE USE OF THIS SOFTWARE, EVEN IF ADVISED OF THE
POSSIBILITY OF SUCH DAMAGE.`

export function createThirdPartyLicenses(root, engine) {
  return `Wake native test engine third-party licenses
================================================

This platform package embeds the following audited engine components:

- deno_core ${engine.crates.denoCore.version} (MIT)
- deno_v8 ${engine.crates.denoV8.version} (MIT)
- Rusty V8 ${engine.crates.rustyV8.version} (MIT)
- V8 ${engine.v8.version} (BSD-3-Clause)

The target-specific Rusty V8 archive is ${engine.crates.rustyV8.prebuiltArchive.name}
(SHA-256 ${engine.crates.rustyV8.prebuiltArchive.sha256}). It is verified before
the release build and is not downloaded by the installed package.

Deno and Rusty V8 — MIT
-----------------------

${DENO_LICENSE}

V8 — BSD-3-Clause
-----------------

${V8_LICENSE}
`
}

export function reproducibleTimestamp() {
  const sourceDateEpoch = process.env.SOURCE_DATE_EPOCH ?? '0'
  if (!/^\d+$/.test(sourceDateEpoch)) {
    throw new Error('SOURCE_DATE_EPOCH must be a non-negative integer')
  }
  const milliseconds = Number(sourceDateEpoch) * 1000
  const date = new Date(milliseconds)
  if (!Number.isFinite(milliseconds) || Number.isNaN(date.valueOf())) {
    throw new Error('SOURCE_DATE_EPOCH is outside the supported date range')
  }
  return date.toISOString().replace('.000Z', 'Z')
}

export function expectedPlatformFiles(packageManifest, contract) {
  if (PLATFORM_CONTRACTS[packageManifest.name] !== contract) {
    throw new Error(`${packageManifest.name} does not match its platform contract`)
  }
  return [
    'LICENSE',
    'README.md',
    THIRD_PARTY_LICENSE_FILE,
    NATIVE_MANIFEST_FILE,
    'package.json',
    NATIVE_SBOM_FILE,
    `wake.${contract.suffix}.node`,
    contract.cliPath,
    contract.hostPath,
  ].sort()
}
