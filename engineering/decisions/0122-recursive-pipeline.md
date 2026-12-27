# ADR 0122: 递归车间与事件驱动的时间预算

- Status: proposed
- Date: 2026-12-25

## Context

批量执行接口需要调用方收齐结果。工位内部若使用同一线程池同步等待子任务，单线程下就可能无法推进。工位执行结束后才检查超时，也无法及时通知调用方。

## Decision

wake_dataflow_engine 拥有带类型的工序组合、扁平执行计划、分支汇合和计时状态。每个 Runtime 共享一组 wake_actor 工人，事件循环独占各次提交的进度和期限。只派发输入完整的工位，计算结果通过消息返回。该库独立于编译业务。

## Invariants

- 车间嵌套不创建新线程。汇合只保存先到的值，输出顺序由声明决定。
- 每次提交独立计时。严格预算过期时只发布一次终态，丢弃迟到的结果。
- Worker 不等待依赖或队列容量。工位与事件接收函数必须遵守非阻塞调用契约。

## Evidence

见 crates/wake_dataflow_engine/tests/execution.rs 的单线程嵌套分支、双线程并行、超时和失败隔离测试。

## Consequences

初版使用单一调度所有者和独立的原生线程池。未提供抢占和硬实时保障。宿主须控制提交速度。公开计划按类型组合，异构内部边使用所有权转移和类型擦除。

## Validation

运行 `cargo test --locked -p wake_dataflow_engine --all-features`，并用 Release 复测流水线。检查编译业务没有反向依赖该库。

## Supersedes

None.

## Removal plan

没有迁移旧流水线或引入临时适配层。未来替换调度实现时保留输入输出类型和终态事件契约。
