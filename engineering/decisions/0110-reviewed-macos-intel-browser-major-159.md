# ADR 0110: macOS Intel 的 Chrome 159 镜像准入

- Status: accepted
- Date: 2026-12-17

## Context

版本 PR #19 的 macOS Intel 运行器使用镜像 20261215.0925.1。CDP 返回的 Chrome for Testing 版本为 159.0.8154.59，超出镜像滚动更新前审查的范围。

## Decision

为 darwin-x64 的实验性 reviewed-major-smoke 清单增加主版本 159。同步 PR、主分支和发布前后消费验证所用的清单。

## Invariants

保持系统浏览器路径、无头模式、CDP 身份和功能验证。其他平台的范围不变。稳定版仍要求五个目标在同一精确主版本上通过一致性检查。

## Evidence

[官方镜像清单](https://github.com/actions/runner-images/blob/d6c8b6f4ab97af8bd0f5c72678fcca2688d87efe/images/macos/macos-15-Readme.md) 与 [Intel 运行器的 CDP 结果](https://github.com/hotlif/wake/actions/runs/49954018157/job/153972855651) 均为 159.0.8154.59。

## Consequences

滚动更新期间新旧镜像都可运行测试，未经审查的主版本仍然被拒绝。

## Validation

运行浏览器清单测试、架构和发布检查，确认 stable readiness 仍为 blocked。在 macOS Intel 的托管运行器上运行浏览器测试和发布前后消费验证。

## Supersedes

None.

## Amends

- [ADR 0102](0102-reviewed-windows-macos-intel-browser-major-158.md): macOS Intel 的已审查主版本增加 159。

## Removal plan

镜像退役时同步清理清单证据、工作流配置和对应测试。
