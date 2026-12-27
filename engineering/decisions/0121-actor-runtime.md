# ADR 0121: 单一所有者的并行构建运行时

- Status: proposed
- Date: 2026-12-25

## Context

扫描需要稳定的模块编号和随发现随提交的并行度。共享队列、输入写锁和同键重算会让独立工作相互等待。

## Decision

由 `wake_dataflow_engine` 持有执行器、就绪工作队列、跨资源续体和增量查询。构建器独占待发现路径、已见集合、模块编号和发布顺序。动态模块图按批次生成读、解析、解析依赖路径三类任务，按完成顺序发现子节点，按 BFS 顺序提交编号。重复端口或回边不创建等待环。

计算结果和后续操作可按任意顺序到达同一条 `Flow` 边。先到的一方存入自己的数据后返回，后到的一方把就绪任务交给目标池。缓存编码可以提前完成，只有宿主提供目标路径才允许启动写入。单个同步 API 调用由宿主收集终态，任务不得调用同步收集。独立批次通过 `fan_out` 复用原有批量信箱。WebAssembly 在所属线程内执行。

## Invariants

- 完整键决定身份，碰撞不能合并不同任务。已发布的槽位在代内不复用。
- 同一增量查询的同一版本只有一个计算者。失败时回退版本并唤醒等待者。分叉独立记录验证状态。
- 保持 BFS 编号与输出顺序。驱动方退出时释放信箱并处理在途任务。
- 运行时不得依赖构建器。单线程环境保留内联执行。

## Evidence

见 crates/wake_dataflow_engine/src/worker/flow.rs、crates/wake_bundler/src/incremental/discovery.rs、
crates/wake_dataflow_engine/src/incremental/engine/storage.rs 和 crates/wake_dataflow_engine/tests/publication.rs。

## Consequences

读取稳定槽位无需持有表锁。竞争失败的预留空间随整代回收。扫描在宿主处控制在途工作量，读取池和写入池隔离文件系统调用。路径缓存只共享已完成的解析结果，冷键并发未命中时允许重复解析。
会话提交、跨进程文件发布等事务须独立维持原有一致性保证。该设计不保证全局无等待。

## Validation

运行 `cargo test -p wake_common -p wake_dataflow_engine --features incremental -p wake_bundler --lib --tests`。
用 `RUSTFLAGS="--cfg loom" cargo test -p wake_dataflow_engine --features incremental --test loom_single_flight` 检查单版本发布模型。
使用 performance_scale 的 Release 示例交替测量一万和五万模块的冷构建、增量更新、CPU、峰值内存和等待。

## Supersedes

None.

## Removal plan

删除构建器的扫描协调线程与等待目标路径的编码线程，保留同步构建入口和缓存格式。后续若更换调度器，先验证顺序、退出、分叉和失败恢复契约。
