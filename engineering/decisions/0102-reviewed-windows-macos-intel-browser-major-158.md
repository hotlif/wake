# ADR 0102: Windows x64 与 macOS Intel 的 Chrome 158 镜像准入

- Status: accepted
- Date: 2026-12-12
- Amended by: [ADR 0106](0106-reviewed-windows-browser-major-159.md)
- Amended by: [ADR 0110](0110-reviewed-macos-intel-browser-major-159.md)

## Context

Windows x64 运行器镜像 20261207.335.1 预装了 Chrome 158.0.8127.108。macOS Intel 镜像 20261207.0896.2 预装了 Chrome for Testing 158.0.8127.107。原有主版本清单在浏览器功能测试开始前拒绝了 CDP 返回的版本。

## Decision

将 158 加入 Windows x64 的实验性 `reviewed-major-conformance` 清单和 macOS Intel 的 `reviewed-major-smoke` 清单。CI、发布前 tarball 验证和发布后注册表验证使用相同的平台清单。

## Invariants

继续要求指定路径的预装浏览器、无头模式、实际 CDP 身份和完整功能测试。未审查的主版本仍会失败。稳定版仍要求五个目标在同一精确主版本上通过一致性测试。

## Evidence

- [Windows 镜像清单](https://github.com/actions/runner-images/blob/d7269aebcabad5f421566ae9484af8a22566dc81/images/windows/Windows2025-VS2026-Readme.md) 与 [Windows CI 的 CDP 结果](https://github.com/hotlif/wake/actions/runs/48992968939/job/150692285755) 中的镜像版本和 Chrome 版本一致。
- [macOS 镜像清单](https://github.com/actions/runner-images/blob/db02e46481895f6c34604448a2792b826e363536/images/macos/macos-15-Readme.md) 记录的 Chrome for Testing 与 [macOS Intel CI 的 CDP 结果](https://github.com/hotlif/wake/actions/runs/48992968939/job/150692285823) 一致。

## Consequences

两份镜像均可继续执行原有功能验证。后续主版本仍需单独核对官方镜像清单和运行器证据。

## Validation

运行 `node scripts/conformance/check-system-browser-conformance.test.mjs`、`yarn release:check`、`yarn architecture:test` 和 `yarn architecture:check`。使用 `--stable-readiness blocked` 验证稳定版限制，在 Windows 和 macOS Intel CI 上复核真实浏览器。

## Supersedes

None.

## Amends

- [ADR 0086](0086-windows-157-and-macos-intel-browser.md): Windows x64 与 macOS Intel 的实验性浏览器证据增加已审查的主版本 158。

## Removal plan

退役该主版本时同步更新镜像清单、CI、发布矩阵和测试。
