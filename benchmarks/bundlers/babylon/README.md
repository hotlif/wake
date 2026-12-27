# Babylon.js 生产构建基准

在 Linux 上使用 Node 24、npm 11、Python 3.10+、仓库 Rust 工具链和 Release 二进制。从仓库根运行以下命令。依赖使用独立的 npm 锁文件，不进入 Wake 的运行时依赖。

```sh
P=benchmarks/bundlers/babylon
cargo build --release --locked -p wake_bundler --example benchmark_session
npm ci --prefix "$P" --ignore-scripts
python3 -B -m unittest discover -s "$P"
mkdir -p .tmp/babylon
cp target/release/examples/benchmark_session .tmp/babylon/wake
python3 "$P/bench.py" --tools .tmp/babylon/wake vite rspack webpack --out .tmp/babylon/samples.jsonl
python3 "$P/report.py" .tmp/babylon/samples.jsonl > .tmp/babylon/summary.csv
```

冒烟测试加 `--runs 1 --warmups 0`，并指定新的 `--out` 路径。输出文件禁止覆盖。两版对照时先将改动前的同一示例程序复制为 `.tmp/babylon/baseline`，再把此路径作为额外的工具加入 `--tools`。默认预热 5 轮，正式 30 轮。每轮按工具循环移位，所有构建串行执行。冷构建和压缩构建每次启动独立进程，整套测试可能耗时一小时以上。

## 输入与校验

- 每次运行复制锁定的 `@babylonjs/core@7.54.3` 到临时目录，保留包的 `sideEffects: true`。Node 的 SourceTextModule 从 index.js 递归解析静态请求，去重后断言 1,901 个内部模块、14,436,330 字节。测试入口另算一个模块。该数字描述输入图，各构建器可以在优化中移除模块。
- 直接加载原始入口，记录 2,029 个公开导出的名称和 JavaScript 类型。非裁剪场景发布完整命名空间。运行产物后逐项比对，验证向量、矩阵、点积以及 NullEngine 场景中的相机、网格、顶点、索引和一次渲染。每种场景下相同 SHA-256 的产物复用执行结果，每次都重新核对当前编辑标记。
- `tree` 只发布 Vector3 和 Matrix，校验导出集合和数学行为。结合完整构建对比产物体积。是否出现字面量 `class NullEngine ` 仅用于诊断，重命名、注释和保守保留副作用均可能影响结果，不能据此证明所有死代码都被移除。
- 增量依次修改一个仅被引用一次且无静态依赖的叶模块、静态引用数最高的模块、另外 100 个模块。每个文件追加独立的可观察写入，接受结果前核对全部累积标记。首轮为每个工具在三种编辑状态下各做一次独立冷构建，应用相同断言。每轮结束恢复临时副本。这里测量的是内容变更，未覆盖增删依赖、HMR 或浏览器页面更新。
- 失败的场景立即停测并记录错误。汇总程序拒绝存在失败、重复或缺失样本的报告。上述检查不能替代 Babylon.js 全量测试或真实 GPU 测试。

## 计时边界

- 单 JS 入口、浏览器目标、关闭 Source Map、输出单文件。Wake 使用 BuildSession，Vite 使用生产 build API，Webpack 和 Rspack 使用 production 编译器。Wake 与 Vite 使用 ESNext，Webpack 和 Rspack 的运行时代码目标为 web + ES2022，没有额外 JS 降级 loader。仅 min 开启各工具自带的压缩器。
- cold、min、tree 从启动子进程前计至产物写盘后收到完成通知，包含工具加载与配置，不包含进程退出、输入复制和产物验证。使用新会话，不清空 OS 页缓存。吞吐量按静态输入字节除以 P50 计算。生产目标、运行时、压缩策略及进程启动成本有差异。
- watch 复用未压缩会话，从文件写完到产物生成计时。Wake 提交变更路径，Webpack 和 Rspack 复用编译器并传入 modifiedFiles，Vite 使用原生 watch，设置 100 ms 的 buildDelay 合并短时间内的变更，包含文件通知和调度延迟，可能在批量写入结束前收到首个事件。unchanged 表示同会话无修改再构建，Vite 无对应触发接口，留空。各工具的缓存和写入策略有差异。
- CPU 来自 Linux 主构建进程 /proc 的用户态和内核态时钟，100% 为一核，含线程、不含独立子进程。短于时钟粒度的更新不宜比较 CPU。RSS 取该进程到采样点为止的 VmHWM，增量行包含之前的峰值。CSV 中 RSS 与 CPU 均取各次中位数。P95 取最近秩，第 29 个有序样本，30 轮只能粗略估算长尾。
