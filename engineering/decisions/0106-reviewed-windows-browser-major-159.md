# ADR 0106: Windows x64 的 Chrome 159 镜像准入

- Status: accepted
- Date: 2026-12-16

## Context

Windows x64 托管镜像 20261213.340.1 的预装 Chrome 已升级至 159.0.8154.59。旧清单在功能测试开始前拒绝了 CDP 返回的版本。

## Decision

仅在 Windows x64 的实验性 `reviewed-major-conformance` 清单中增加 159。CI、发布前 tarball 验证和发布后安装验证使用同一清单。

## Invariants

继续校验指定的系统浏览器路径、无头模式、CDP 身份和功能结果。其他平台的准入范围保持不变。稳定版仍要求五个目标使用同一个精确主版本通过一致性检查。

## Evidence

[官方镜像清单](https://github.com/actions/runner-images/blob/e0e698c0069024388ecf0f892e63270d337dc4ca/images/windows/Windows2025-VS2026-Readme.md) 与 [Windows CI 运行记录](https://github.com/hotlif/wake/actions/runs/49740288871/job/153228568971) 中的镜像和 Chrome 版本一致。

## Consequences

Windows 新旧镜像可以在滚动更新期间运行完整验证。未经审查的主版本仍被拒绝。

## Validation

运行浏览器清单测试、架构测试和发布检查，核对 `--stable-readiness blocked`，并在 Windows CI 复核 CDP 身份和功能。

## Supersedes

None.

## Amends

- [ADR 0102](0102-reviewed-windows-macos-intel-browser-major-158.md): Windows x64 的实验性浏览器清单增加已审查的主版本 159。

## Removal plan

镜像退役时同步移除对应证据、工作流配置和测试。
