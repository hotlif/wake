# ADR 0108: Federation 动态分块按需并行预检

- Status: proposed
- Date: 2026-12-17

## Context

ADR 0087 的队列已支持并发。分块加载器在依赖脚本执行和样式应用之后才向宿主请求下一份资源，
使同源生产环境的 verified-get 每层都多等网络往返。

## Decision

容器通过可选的 v1 broker 方法提交当前动态导入的静态依赖。分块图归生成代码，宿主继续负责
锁、清单闭包、实际策略和六项并发上限。预检身份增加 buildId，凭据遵守 ADR 0107。

## Invariants

动态边只在调用时展开。预检不执行脚本或安装样式。原生加载保持依赖、样式顺序与 SRI。
旧宿主或容器继续通过 loadFederatedAsset 加载。失败不能留下可复用的成功记录。

## Evidence

见 `crates/wake_bundler/src/incremental.rs` 的 ensure 和 `npm/wake/src/federation.ts` 的生产队列。

## Consequences

同一导入可以并行下载多份资源。切换构建后会重新校验。no-store 仍可能让原生标签再次下载正文。

## Validation

运行 wake_bundler 的 federation 测试、Wake test:federation 和生产 HTTPS 动态导入用例。

## Supersedes

None.

## Removal plan

v1 仍需支持缺少可选方法的宿主。
