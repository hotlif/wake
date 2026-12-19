# ADR 0114: 独立的 npm 构建发行包

- Status: proposed
- Date: 2026-12-18

## Context

只使用 Node 构建功能的消费者也要下载完整发行包的浏览器编译器与原生测试宿主。

本提案涉及 [ADR 0085](0085-changesets-npm-release.md) 的现有约束，拟扩展固定版本组和发布顺序。

## Decision

新增 `@crab-dev/wake-core` 和五个配套平台包。完整发行包继续提供原有子路径与测试宿主。精简包从同一套产物选取构建模块和类型，平台包携带 [ADR 0115](0115-single-native-cli.md) 定义的原生启动器、同一份 Node 扩展及分发元数据。

## Invariants

- 保持完整包的现有安装契约。精简包不能传递安装完整包，不能在运行时下载缺失的宿主。
- 同一固定版本组发布。先发布原生扩展，再发布精简入口。按平台比对两个发行包中的启动器与扩展字节，使用独立 npm 项目验证安装与构建。

## Evidence

见 `scripts/build/stage-core.mjs`、`scripts/release/check-core-consumer.mjs` 和发布矩阵。

## Consequences

消费者主动选择发行包。两者共用 wake 命令，同一项目应选择一个入口。新增六个 npm 包需要在首次发布前具备对应的发布权限。

## Validation

运行版本、发布覆盖、包内容和独立安装检查，确认无 WASM 与测试宿主仍可构建。

## Supersedes

None.

## Removal plan

None.
