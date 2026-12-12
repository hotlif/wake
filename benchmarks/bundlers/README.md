# Northstar 生产构建对比

从仓库根运行，使用 Node 22.12+ 和当前工作树的 Wake release CLI。依赖由这个目录的 npm 锁文件固定。
资源采样需要 CPython 3.10+ 标准库。Windows 用 `python`，Linux 和 macOS 用 `python3` 和 `ps`。
可用环境变量 `WAKE_BENCH_PYTHON` 指定解释器路径。

```sh
cargo build --release --locked -p wake_cli
npm ci --prefix benchmarks/bundlers --ignore-scripts
npm test --prefix benchmarks/bundlers
npm run bench --prefix benchmarks/bundlers
```

快速验证运行 `node benchmarks/bundlers/run.mjs --runs 1 --warmups 0`。只测一组可在该命令后加
`--suite bundle` 或 `--suite next`。默认两组各预热 1 轮，纯计时 5 轮，另测资源 3 轮，轮换顺序，
串行执行。终端显示中位数和相对耗时，完整的逐次记录写到仓库 `.tmp/bundlers/`。
资源轮数默认取计时轮数与 3 的较小值，可用 `--resource-runs N` 指定。设为 0 时跳过资源采样，无需 Python。

| 组 | 入口与基准 | 产物 |
| --- | --- | --- |
| bundle | Wake release CLI 为基准，Rspack 和 webpack 各用自己的 Node API | browser IIFE，生产压缩，关闭 Source Map，严格单个 JS |
| next | 同一 Next.js Pages Router 首页，`next build --webpack` 为基准，对比 `next build --turbopack` | 完整框架构建，含服务端编译和静态预渲染 |

倍数为本工具耗时中位数除以同组基准的中位数，越小越快。Next.js 使用自带的 webpack，
与独立安装的 webpack 分开记录。框架组的耗时和产物范围不同，不跨组计算倍数。
体积统计独立组的单文件和框架组 `.next/static` 下全部 JS，逐文件统计原始、gzip-9、Brotli-11 字节再分别求和。
后者包含框架和其他路由代码，不能据此推断首页实际下载量。

## 测量步骤

1. 在独立临时项目中运行 [Northstar](../../fixtures/2k-modules/README.md) 原有的生成器与验证器，
   校验 2,000 个可达模块、依赖图和已提交的业务输出。独立组复用原入口，框架组从首页调用同一个
   `runApplication()`。项目的 Browserslist 来自原样例的 `wake.config.toml`。
   在测量前将 Wake release CLI 复制到本次临时目录并核对 SHA-256。所有轮次执行同一份副本，
   其他任务重新构建仓库的 CLI 不会替换本轮使用的版本。
2. **cold** 从无产物、无构建缓存的目录启动新进程，开启磁盘缓存，计入首次写缓存的成本。
3. **edit** 仅将 `input/src/core/config.js` 中的版本号从 `2026.8` 改为 `2026.9`，
   保留上一步的产物和磁盘缓存，再启动新进程。每对样本结束后清理该工具的产物和缓存。
   这是跨进程重建，无法代表开发服务器中的 HMR 或同会话增量延迟。操作系统文件缓存不清空。
4. 计时从创建子进程前到进程退出。源码生成、文件编辑、正确性检查和压缩统计均在计时外。
   每次独立构建都执行产物并逐字比较 stdout。每次框架构建都核对预渲染首页的完整业务结果。
   编辑后的预期由直接执行修改后的源码得到，必须与原结果不同。预热也校验，失败立即退出。

## 内存和 CPU

资源轮重新执行相同的 cold → edit 构建与校验。采样器和压缩统计都在被测进程之外。
资源轮的耗时只用于计算当轮 CPU 占用率，不进入纯计时或体积汇总。

- 峰值常驻内存为各次采样中同时存活的构建进程 RSS 之和的最大值，Windows 取工作集。
  目标采样间隔为 20 ms。短峰值可能漏采，共享页可能重复计入。1 MiB = 1,048,576 字节。
- CPU 时间为用户态与内核态之和。Windows 用 Job Object 汇总构建进程及其后代，Linux 和 macOS
  用独立进程组统计 RSS，用 `wait4` 统计构建进程及其已回收子进程的 CPU 时间。
- 平均占用核数 = 本次 CPU 时间 / 本次资源轮墙钟时间。平均 CPU 百分比再除以整机逻辑核数，
  100% 代表所有逻辑核满载。占用率先按样本计算，再取中位数。

## 复查结果

- JSON 的 `metadata` 和 `input` 包含机器、工具版本、Wake 二进制哈希和源码摘要。
  通过环境变量 `WAKE_BENCH_NOTES` 记录电源模式和后台负载。正式复测时避免与其他构建并发。
- `samples` 按执行顺序保存每对构建的耗时、缓存文件数和 JS 清单摘要。摘要包含相对文件名与内容哈希。
  缓存文件数只证明有文件写入，不能当作缓存命中数。
- `resourceSamples` 保存独立资源轮的原始记录。`summary` 按工具和阶段分别汇总正式轮次，各指标取中位数。
  单轮适合排查配置，不能据此判断稳定的性能差距。
  测试不设置机器耗时阈值。
