# wake_dataflow_engine

用带类型的端口描述数据依赖。输入齐备时，调度分片把可执行节点送入共享计算池。节点只接收数据，
任务之间通过消息流转。原生引擎不依赖编译器或打包器。

## 数据流图

```rust
use wake_dataflow_engine::{Graph, Stage, Engine, Event};
use std::{sync::mpsc, time::Duration};

let mut graph = Graph::<u32>::new("example");
let input = graph.input();
let a = graph.stage(input, Stage::pure("increment", |x| x + 1));
let b = graph.stage(input, Stage::pure("double", |x| x * 2));
let pair = graph.join(a, b);
let sum = graph.stage(pair, Stage::pure("sum", |(a, b)| a + b));
let output = graph.join(a, sum);
let plan = graph.compile(output).reserve_bytes(1024);
let engine = Engine::builder().workers(4).shards(2)
    .max_in_flight(256).memory_budget(262144).message_budget(8192)
    .cache_entries(128).trace_capacity(256).build().unwrap();
let (tx, rx) = mpsc::channel();
engine.try_submit(&plan, 3, move |event| { let _ = tx.send(event); }).unwrap();
// 只有示例宿主收集结果，工位中禁止同步收集。
assert!(matches!(rx.recv_timeout(Duration::from_secs(5)),
    Ok(Event::Finished(Ok((4, 10))))));
```

- 端口只允许指向同一张图里已定义的节点。编译时从输出反向消除无关节点，包含无关的文件写入。需要执行的副作用必须连到输出。
- 每次提交拥有独立的汇合状态。先到的值由汇合槽或分片保存，各分支无需相互等待。同一端口可连接多个消费者。输入按声明位置汇合。
- 图的共享边只接受 `Frozen` 封闭类型集合。扇出时最后一个消费者接收原值，其他消费者接收副本。大数据优先用 `Arc<[u8]>`、`Arc<str>` 等不可变快照。
- `Workshop` 可递归组合，适合单一所有者的自定义类型。普通所有权通道要求 `Send`，因此调用方仍须避免在值中嵌入共享可变状态。显式 `broadcast` 只共享不可变快照。

## 非阻塞与容量

大型同步图可以走执行块路径。归并树使用后序指令，共享分支和长链使用连续边表。计算线程按完成速度领取下一块。
块内中间结果留在本地栈，跨块的两个输入按端口顺序汇合。先完成的线程交出结果后继续工作。
入口分片只处理启动、续派和终态。执行块共享计算池，领取新块不计入跨分片迁移数。

启用逐节点追踪或普通提交的结果缓存时，首次使用会展开并保存逐节点计划，内存占用会增加。
有预算、异步请求或文件操作的图继续使用通用调度。
以下分片迁移和每批节点上限适用于通用调度。

每个分片独占本地事件队列、到期时间、输入匹配和结果订阅。默认使用 1 至 4 个分片。一次提交可以跨多个分片。
编译计划为分支分配逻辑编号，运行时映射到实际分片。开启缓存时，同一纯节点保持稳定归属，保证同键请求只登记一次。
各分片直接交换跨区输入，独立调度本地计算。只有预算事件与终态汇集到提交入口。所有分片共享同一组计算线程。
调度和计算线程没有就绪工作时可以休眠。每分片为无期限计算额外预派发最多三个任务，减少完成消息往返造成的空档。计时任务和文件操作维持原并发窗口。
多分片默认开启动态均衡。分片积压了足够多的就绪计算时，可将一批尚未派发的同步计算移交给同一图内的空闲分片。
接收方派发计算，完成后将输出发回原归属分片。已开始的节点、文件读写、外部请求、计时作用域内的节点和启用缓存的普通提交保留原调度方式。
使用 `Engine::builder().dynamic_balancing(false)` 可关闭迁移，计算池仍可并行执行。
回调必须快速返回，多个分片的回调可并行执行。

`Stage::request` 只发起外部操作，后端持有一次性 `Reply`，完成时调用 `complete`。
丢弃回复端会产生失败事件。后端长期保留回复端时应配置期限。超时丢弃迟到的结果，已启动的操作仍占用预留额度直至退出。
在计算节点或观察回调里调用引擎旧同步批处理、阻塞信号等待或同步增量会话会触发保护性 panic。
用户提供的闭包仍须自行遵守非阻塞契约，Rust 无法静态禁止任意系统调用。

- `try_submit` 在入口检查在途提交数、消息额度和声明的在途字节数。拒绝时立即返回原输入和原因，不调用回调。宿主可在容量释放后重试。
- `submit` 和 `submit_message` 在拒绝时就地通知 `Overloaded`。正常情况下回调在所属调度分片执行。
- 默认最多 65,536 个在途提交。消息和内存额度默认不设上限。每次提交按 `Plan::message_cost()` 保守预留，每条指令两个位置，另加起点和终点。
- 设置 `memory_budget` 后必须为计划声明非零 `reserve_bytes`，覆盖中间结果、分支副本及汇合值。这是调用方承诺的在途预算，无法限制进程 RSS、用户自行分配的内存或缓存驻留字节。

## 增量、重放和测量

`Stage::pure` 接收函数指针。所有影响输出的配置都应包含在输入中，禁止函数读取全局可变状态或产生副作用。
`cache_entries` 限定每分片按写入顺序保留的成功结果数。键包括节点身份和完整输入，相同哈希仍比较真实值。
同键在途请求登记订阅，失败也会通知各订阅者。上游结果相等时，下游纯节点命中缓存即可跳过计算。
重新编译计划会创建新身份。大输入的哈希和比较仍有成本。普通节点与 IO 不自动缓存。

`replay` 使用宿主提供的不可变输入快照重新执行全纯计划，跳过缓存。包含未声明纯度的节点或外部请求时直接拒绝。
`metrics().migrated_nodes` 累计统计由其他分片派发并实际执行的节点。追踪中 `owner_shard` 表示原归属，`shard` 表示实际派发分片，两者都与计算线程编号无关。
`metrics()` 返回累计计数与时间，`try_trace()` 按写入顺序取出调度分片编号、节点路径、资源类别、等候时间和执行时间。
默认关闭追踪，设置容量后溢出覆盖最旧记录并累计丢弃数量。外部请求执行时间只覆盖发起过程。
`cargo run --release --example dataflow` 在 1 和 4 个计算线程上运行相同的 1 万条输入，逐项对比输出。

## 从定义到提交

下面的函数由长期运行的宿主调用。宿主持有 Runtime，并将回调收到的事件转发给自己的事件循环。

```rust
use std::time::Duration;
use wake_dataflow_engine::{Budget, Event, Pipeline, Policy, Runtime, Stage, Workshop};

fn submit(rt: &Runtime, input: (String, Vec<u8>),
          notify: impl FnMut(Event<usize>) + Send + 'static) {
    let text = Workshop::new("text")
        .budget(Duration::from_millis(100))
        .stage(Stage::new("bytes", |s: String| s.len())
            .budget(Budget::new(Duration::from_millis(20), Policy::Warn)));
    let binary = Workshop::new("binary")
        .stage(Stage::new("length", |b: Vec<u8>| b.len()));
    let totals = Workshop::new("totals")
        .parallel(text, binary)
        .stage(Stage::new("sum", |(a, b): (usize, usize)| a + b));
    let plan = Pipeline::new("order")
        .budget(Duration::from_secs(1))
        .workshop(totals)
        .compile();

    rt.submit(&plan, input, notify);
}
```

实际应用可在启动时编译一次计划，多次提交不同的输入。输入按所有权移动。
两个分支分别消费元组的左右值，输出仍按声明顺序排列。需要共享输入时可以显式传递两个 Arc 句柄。
通过嵌套 parallel 组合更多分支。工位可用 Stage::try_new 返回 Result<T, String>。

## 事件和时间

- 根流水线预算从提交开始，子车间和工位从进入该层开始。时间使用 Instant，包括等候执行容量和结果回传。父层只计算一次墙钟时间。
- budget 接收 Duration 时默认使用 Fail。达到截止时间即过期。未设置预算的节点不注册计时器。
- 到期时只发一次 BudgetExceeded。Report 和 Warn 继续流转，宿主按事件中的 policy 区分记录与告警。正常离开计时范围时会发 Measured，包含完整路径和实际耗时。
- Fail 终止本次提交，取消待执行工作，拒收迟到结果。已经运行的函数执行到自然结束，外部副作用不会自动回滚。
- 每次提交只有一个 Finished 事件。工位返回错误或发生可展开的 panic 时，失败事件包含工位路径。panic=abort 无法恢复。
- 丢弃 Runtime 句柄不会同步等待。已接收的工作在后台继续执行，宿主退出进程前应自行处理终态事件。

## 并发边界

嵌套定义一次展开成扁平指令。每次提交拥有独立的汇合结果和计时状态。
队列只在有计算容量时派发工位，完成消息通过非阻塞入队返回。空闲调度线程由新消息或最近的截止时间唤醒。
Worker 不等待另一个工位，分支未齐时由调度器暂存已有结果。

工位和回调都需要遵守非阻塞契约。回调在调度线程执行，耗时操作会延迟同一 Runtime 的其他事件。
计时属于软期限，不提供操作系统硬实时保证。
当前原生执行器不面向浏览器 WASM。打包器复用执行器和增量图，尚未切换为上述流水线。

## 验证

```sh
cargo test --locked -p wake_dataflow_engine --all-features
cargo test --locked --release -p wake_dataflow_engine
```

## 执行资源

| Cargo feature | 能力 |
| --- | --- |
| 默认 `parallel` | `worker` 执行器、信箱、通知和原生事件循环 |
| `io` | 独立的读、写执行池及文件任务，原生平台可用 |
| `incremental` | 显式 revision、输入失效、缓存和任务宏 |
| `full` | 同时启用上述三项 |
| 关闭全部特性 | 只定义和编译计划 |

`Engine` 与 `Runtime` 是同一类型。`Dataflow`、`Pipeline` 和 `Workshop` 共用同一套组合规则。
任务通过 `Task::RESOURCE` 声明所需资源，工位间转移值的所有权。调用方提供的关联编号随事件原样返回，不参与缓存。

```rust
# #[cfg(feature = "io")]
# fn example() -> std::io::Result<()> {
use wake_dataflow_engine::{Dataflow, Engine, Message, Stage, io::ReadFile};
use std::path::PathBuf;
let engine = Engine::builder().workers(4).read_concurrency(2).write_concurrency(1).build()?;
let size = Dataflow::new("size").task(ReadFile)
    .stage(Stage::new("length", |bytes: Vec<u8>| bytes.len())).compile();
let (tx, rx) = std::sync::mpsc::channel();
engine.submit_message(&size, Message::new(7, PathBuf::from("Cargo.toml")), move |event| {
    let _ = tx.send(event);
});
assert_eq!(rx.recv_timeout(std::time::Duration::from_secs(5)).unwrap().correlation(), 7);
# Ok(())
# }
# #[cfg(feature = "io")]
# example().unwrap();
```

读取文件、列目录和读取元数据使用读池。创建目录和写文件使用写池。两个系统调用服务独立限流，默认各一个线程。
文件任务用标准库阻塞系统调用，计算池保持可用。写入在目标目录创建临时文件，完成后发布，拒绝覆盖已有路径。
期限无法撤回已执行的副作用。宿主需要自行处理重试和版本发布。

启用 `incremental` 后，使用 `Engine::builder().incremental(true)` 创建独立图，再通过
`engine.incremental()` 获取。显式查询可复用结果。开启该功能时纯节点默认每分片缓存 1024 项，可用 `cache_entries(0)` 关闭。
既有同步批处理及同键查询可能等待，避免从计算工位调用这些接口。


## 单图验证

```sh
cargo test --locked --all-features --test sharding
cargo run --locked --release --example wide_graph -- 10000 4 2000
cargo run --locked --release --example wide_graph -- 50000 4 2000
cargo test --locked --release --test migration
cargo run --locked --release --example wide_graph -- 100000 4 2000 --repeat=6
cargo run --locked --release --example wide_graph -- 500000 4 2000 --hotspot --repeat=6
```

三个参数依次为输入条数、调度分片数和每个叶节点的计算轮数。固定 4 个计算线程，默认只提交一次。`--repeat=6` 复用图计划，顺序提交六次，每次独立校验。
在四分片且输入不少于 16384 条时，`--hotspot` 按计划的分块移位规则将重计算集中到一个归属分片。
每条输入独立计算，随后按二叉树归并。程序输出执行纳秒数和校验值，断言串行参考结果及执行次数。
将第二个参数设为 1 可在同一版本内隔离调度分片的影响。Linux 采样程序可以增加 `--probe`，
在 ready 和 done 两处分别发送换行，区间内采集进程 CPU 时钟差，并在 done 处读取进程历史峰值 RSS 和标准错误流中的累计迁移数。

使用 `--skew` 可以把每 128 条输入的计算集中在前 32 条，每条高成本输入执行四倍轮数。
将轮数设为 0 可以观察极短节点的调度成本。两种模式均核对串行结果和实际执行节点数。

```sh
cargo run --locked --release --example wide_graph -- 50000 4 2000 --skew
cargo run --locked --release --example wide_graph -- 50000 4 0
```

`metrics().batches` 统计派发后开始执行的批次数，`batched_nodes` 统计在批内执行的节点数。
执行块路径按 Worker 每次领取工作到交还执行权计批，执行时间包含块内归并，排队时间按派发计。错误仍包含原节点路径。
使用 `--direct` 可以对同一输入进行四线程 Rust 分块计算，计入线程创建和回收，跳过建图和调度。三种模式都核对串行参考结果。

```sh
cargo run --locked --release --example wide_graph -- 500000 4 2000 --hotspot --direct --repeat=7
```

## 多消费者和内存生命周期

`Graph::share` 将所有权移入 `Arc<T>`，适合多个消费者读取同一大对象。已经使用 `Arc` 的端口可直接连接多个消费者。普通 `Vec` 和 `String` 的多播仍遵循各自的克隆语义。
`Graph::join_all` 将同类型端口按声明顺序汇合，允许重复端口。空列表返回 `None`。这两个辅助方法会构造实际的图节点，受正常的计数和纯度规则约束。

```rust
use wake_dataflow_engine::{Graph, Stage};
let mut graph = Graph::<Vec<u64>>::new("orders");
let input = graph.input();
let data = graph.share(input);
let first = graph.stage(data, Stage::new("first", |v: std::sync::Arc<Vec<u64>>| v[0]));
let last = graph.stage(data, Stage::new("last", |v: std::sync::Arc<Vec<u64>>| v[v.len() - 1]));
let output = graph.join_all(&[last, first, last]).unwrap();
let plan = graph.compile(output);
```

执行块向最后一个消费者移动值。未消费的值在失败或取消后随所属执行单元及汇合槽释放。汇合页按首个输入分配，配对后立即取走数据。整页完成后，每个执行分支最多保留四张空页供后续块复用，分支退出时释放。每个计算线程复用空栈，最多保留 128 个空值位置和 128 个空边范围位置。执行计划、应用持有的输出和显式结果缓存有各自的生命周期。

### 单独测量分配

```sh
cargo run --locked --release --example dag_timing -- 500000 diamond 7 --phases
cargo run --locked --release --example allocations -- 500000 diamond 4 --phases
cargo run --locked --release --example allocations -- 10000 diamond 500
```

第二个参数支持 `wide`、`diamond`、`linear`、`fanout`、`random`、`random-wide`。第三个参数为提交次数。

`allocations --phases` 分开报告构图（`graph`）和计划编译（`plan`）。两行分别给出本阶段微秒数、结束时的活跃堆和阶段内峰值，字节数均相对构图前。省略选项时只输出 `plan` 和执行行，计划峰值覆盖构图和编译。进程峰值 RSS 应用未插桩进程的 VmHWM 单独测量。

执行行报告提交到返回的微秒数、分配次数、累计分配字节数、归还额度后的活跃堆字节数和相对提交前的峰值增量。计数器覆盖整个进程，分配插桩会改变时间，同图速度对照使用 `dag_timing`，每行输出执行纳秒数和校验值。加上 `--phases` 时另向标准错误输出构图和编译纳秒数。两者均使用四个计算线程和四个调度分片。两种随机图均采用固定种子。`random` 从第三项起依赖前一项及一个随机早期节点。`random-wide` 先生成 1024 个独立输入，后续每项依赖向前 1024 项的位置及一个随机早期节点。每次提交都校验输出和计算节点执行总数。
