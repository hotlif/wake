# ADR 0109: macOS arm64 的 Chrome 159 镜像准入

- Status: accepted
- Date: 2026-12-17

## Context

GitHub 将 macos-15-arm64 托管镜像更新至 20261215.0602.1。系统 Chrome 的 CDP 身份为 159.0.8154.59，原有清单在功能测试开始前拒绝了这个版本。

## Decision

将 159 加入 darwin-arm64 的实验性 reviewed-major-smoke 清单。CI、发布前 tarball 验证和发布后 npm 消费验证使用同一范围。

## Invariants

继续校验系统浏览器路径、无头模式、CDP 身份和功能结果。其他平台的版本范围保持不变。稳定版仍要求五个目标使用同一精确主版本通过一致性检查。

## Evidence

[官方镜像清单](https://github.com/actions/runner-images/blob/e6ed43a08d6765b7122427ce19f292e52a53c18f/images/macos/macos-15-arm64-Readme.md) 和 [CI 运行记录](https://github.com/hotlif/wake/actions/runs/49946862717/job/153948635168) 中的镜像与 Google Chrome 版本一致。

## Consequences

滚动更新期间可以在新旧镜像上执行完整功能验证。后续主版本仍需独立审查。

## Validation

运行浏览器清单、架构和发布检查，确认 stable readiness 仍为 blocked。由 macOS arm64 托管运行器执行 CDP、浏览器功能和发布前后消费验证。

## Supersedes

None.

## Amends

- [ADR 0088](0088-reviewed-macos-arm64-browser-major-158.md): 在 macOS arm64 的已审查主版本中增加 159。

## Removal plan

镜像退役时同步移除相应证据、工作流配置和测试。
