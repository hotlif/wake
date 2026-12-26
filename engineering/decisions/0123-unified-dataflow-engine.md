# ADR 0123: 统一数据流执行器与独立读写任务

- Status: proposed
- Date: 2026-12-25

## Context

递归车间和增量图共用线程池实现。同步文件操作若占满计算线程，已就绪的计算也会被磁盘拖住。

## Decision

将 wake_actor 的执行器与信箱移入 wake_dataflow_engine 的 worker 模块，将 wake_turbo 的查询图移入 incremental。文件任务由 io 模块提供。过程宏按 Rust 编译要求保留为 wake_turbo_macros。原生事件循环按资源分配任务，独立控制计算、读取和写入的并发数。

## Invariants

- 组合关系只存在于计划中，任务接收拥有所有权的输入。消息关联编号随终态和预算事件返回。
- 调度线程独占汇合和期限状态。只将已就绪任务投递给有空位的池。任何一个池饱和时，其他池仍可前进。
- 显式增量查询负责版本和失效。文件副作用不自动重放或缓存。

## Evidence

见 crates/wake_dataflow_engine/tests/unified.rs、io.rs、execution.rs 和 loom_single_flight.rs。

## Consequences

原有调用方迁移包路径，保留同步接口语义。文件任务可阻塞专属线程。超时丢弃迟到结果，无法撤销已发出的系统调用。编译器的业务图继续由调用方管理。

## Validation

运行 `cargo test --locked -p wake_dataflow_engine --all-features`、无默认特性测试和 ADR 0121 的并发模型测试。

## Supersedes

None.

## Removal plan

旧包已移除。若替换文件后端，保留任务输入输出、并发上限、写入冲突及超时语义测试。
