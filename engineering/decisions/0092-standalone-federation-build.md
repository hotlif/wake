# ADR 0092: 独立发布 Federation 容器

- Status: accepted
- Date: 2026-12-11

## Context

文档站用空应用入口构建远程演示，再将清单引用的资源部署到站点的 `public/`。下一次应用构建会把站点
静态资源和旧版本一起复制到中间目录。另建项目根可以隔离复制，但可能改变包解析和 `buildId`。

## Decision

`wake_app` 提供一次性容器构建服务。Rust CLI、npm CLI 与 Node API 复用它。项目根、生成输入、
容器和共享提供方的编译、声明绑定、锁校验和清单生成沿用生产构建路径。仅应用产品需要编译宿主、
生成 bootstrap 和 HTML、复制站点静态资源。宿主负责注册运行时依赖的远程容器。

独立产品使用 ADR 0026 的目录事务和单独的 `federation` 所有权标记，默认输出到 `dist-federation`。
保留已有应用目录及其标记。切换调用方时使用新的输出目录，部署者在资源到位后更新其版本指针。

## Invariants

- 相同根、编译输入和选项产生与应用构建逐字节一致的远程清单与资源。隐藏映射仍在项目私有目录。
- 所有编译视图仍归同一个 ADR 0028 的 BuildGeneration 所有。无应用入口也可构建，不遍历站点 `public/`。
- 只有启用 Federation 的项目可以发布。支持仅提供共享依赖的容器。保留生产 singleton 和 lock 校验。
- 清单和公开资源只提交一次，拒绝接管其他产品目录。失败和提交前的取消保留上一份公开产物。

## Evidence

`crates/wake_app/src/federation.rs` 生成生产清单。`npm/wake/test/api.test.mjs` 对照相同根下的两种构建、
历史版本复制量、产物字节和失败恢复。`crates/wake_cli/tests/cli_output.rs` 覆盖无应用入口的命令行构建。

## Consequences

站点保留任意数量的历史版本不会扩大独立构建的公开文件集合。该服务仍执行一次生产编译和目录提交。
站点的版本保留策略、浏览器加载时机和开发服务器的更新协议保持原样。

## Validation

- `cargo +1.95.0 test -p wake_app --lib federation`
- `cargo +1.95.0 test -p wake_cli --test cli_output federation`
- `corepack yarn workspace @crab-dev/wake test` 和 `corepack yarn workspace @crab-dev/wake typecheck`
- `corepack yarn architecture:test` 和 `corepack yarn architecture:check`

## Supersedes

None.

## Removal plan

无临时兼容路径。完整应用构建继续支持同一项目中的宿主与远程容器联合发布。
