# Northstar 生产构建对比

从仓库根运行，使用 Node 22.12+ 和当前工作树的 Wake release CLI。依赖由这个目录的 npm 锁文件固定。
资源采样需要 CPython 3.10+ 标准库。Windows 用 `python`，Linux 和 macOS 用 `python3` 和 `ps`。
可用环境变量 `WAKE_BENCH_PYTHON` 指定解释器路径。
大图压缩可能超过 Node 默认堆上限。文档中的两组实测均设置
`NODE_OPTIONS=--max-old-space-size=10240`。在 PowerShell 中可用
`$env:NODE_OPTIONS='--max-old-space-size=10240'` 设置。请为系统分页文件和构建缓存预留磁盘空间。

```sh
cargo build --release --locked -p wake_cli
npm ci --prefix benchmarks/bundlers --ignore-scripts
npm test --prefix benchmarks/bundlers
npm run bench --prefix benchmarks/bundlers
```

单轮验证运行 `node benchmarks/bundlers/run.mjs --runs 1 --warmups 0 --resource-runs 0`。只测一组可在该命令后加
`--suite bundle` 或 `--suite next`。默认两组各预热 1 轮，纯计时 5 轮，另测资源 3 轮，轮换顺序，
串行执行。终端显示中位数和相对耗时，完整的逐次记录写到仓库 `.tmp/bundlers/`。
单次运行期间，`*.partial.jsonl` 先写环境和输入，再逐行追加已校验的完整 cold/edit 对。
中断时保留这些记录供排查，完整 JSON 报告写出后删除临时记录。文档只导入完整报告。
资源轮数默认取计时轮数与 3 的较小值，可用 `--resource-runs N` 指定。设为 0 时跳过资源采样，无需 Python。

单独复测首次构建可运行 `node benchmarks/bundlers/run.mjs --suite first`。同一份已读过的源码，
每次新进程、空产物目录和空构建缓存。Wake 仍启用持久缓存。双方各预热一次，随后交错六对，
各有三对先运行。每次都执行脚本验证业务输出并核对单个工具的产物摘要。此组只测首次构建，
不计编辑和资源采样，不并入文档榜单。六对用于筛选，稳定领先的判定见
[首次构建目标](../../engineering/PERFORMANCE.md)。

另测全新路径可运行 `node benchmarks/bundlers/run.mjs --suite first --fresh`。
先用原有流程确认源码树和业务输出，再把核验过的文件逐次写入全新的临时目录，每个目录仅供一个进程使用。
默认六对，不预热。准备、执行结果校验和清理均在计时外，不主动清除系统页缓存。
报告记录每次的目录名，五组验收拒绝复用同一目录，也不能混入已读目录的报告。
该命令直接从已核验的源码写文件，历史新目录实验使用同一份源码的 ZIP 解压，两批测量单独统计。

用同一机器及相同二进制在五个时段各运行一组，再执行
`node benchmarks/bundlers/first-goal.mjs <报告1> <报告2> <报告3> <报告4> <报告5>`。
每组 Wake 中位数都须快于 Bun，30 对中至少 20 对更快。任一条件未满足返回非零退出码。
另列每组是否达到 10% 余量。重复报告、输入变化、二进制或测量环境不一致均拒绝合并。

| 组 | 入口与基准 | 产物 |
| --- | --- | --- |
| bundle | Wake release CLI 为基准，对比 esbuild、Bun、Rolldown、Vite、Rspack、Rsbuild、Parcel、Rollup 和 webpack | 浏览器单脚本，生产压缩，关闭 Source Map |
| next | 同一 Next.js Pages Router 首页，`next build --webpack` 为基准，对比 `next build --turbopack` | 完整框架构建，含服务端编译和静态预渲染 |

倍数为本工具耗时中位数除以同组基准的中位数，越小越快。Next.js 使用自带的 webpack，
与独立安装的 webpack 分开记录。框架组的耗时和产物范围不同，不跨组计算倍数。
体积统计独立组的单文件和框架组 `.next/static` 下全部 JS，逐文件统计原始、gzip-9、Brotli-11 字节再分别求和。
后者包含框架和其他路由代码，不能据此推断首页实际下载量。

Wake 和 Bun 走原生 CLI，其他独立入口走各自的 Node API。Rollup 和独立 webpack 统一由 esbuild
压缩最终脚本，压缩时间计入构建。
两者分别通过 `renderChunk` 和 `minimizer-webpack-plugin` 接入 esbuild。
框架组的内置 webpack 保留构建 Worker，并用 gzip 压缩磁盘缓存，压缩和解压都计入耗时。
Turbopack 启用文件系统缓存。两个框架入口都使用各自内置的 JS 压缩器。
Vite 与 Rolldown、Rsbuild 与 Rspack 分别测上层工具和直接调用引擎的开销。
Parcel 使用浏览器 global 输出，其余使用 IIFE。Bun 指定 browser，其他入口使用样例的浏览器版本或对应的目标数组。

## 项目规模

所有组共用 [Northstar 的规模配置](../../fixtures/2k-modules/profile.mjs)。12 个业务域中有
240 个 API 客户端、320 个模型、360 条规则、320 个指标、352 个组件、240 个本地化包和 80 个页面。
加上 63 个分组、7 个索引、16 个核心模块和 2 个应用根模块，共有 2,000 个源文件、5,072 条静态依赖。
业务入口实际使用各组导出。[项目清单](../../fixtures/2k-modules/expected/project.json) 记录分类、源码树 SHA-256 和运行结果。

`archive/50k/` 只保留历史输入，供 `first-goal.mjs` 复核旧报告。当前构建和文档表格均使用 2,000 模块样例。

## 测量步骤

1. 在独立临时项目中复用 [Northstar](../../fixtures/2k-modules/README.md) 的生成器与验证器，
   使用样例的规模配置和 `expected/`。两次生成的 `input/src` 必须逐字节一致，实查 2,000 个独立
   JavaScript 文件的静态导入，确认从 `application.js` 可达全部文件，并核对业务输出。
   独立组另计一个入口，共 2,001 个文件。框架组从首页调用同一个
   `runApplication()`。项目的 Browserslist 来自原样例的 `wake.config.toml`。
   校验后，在独立组的临时 `input/package.json` 中将 `sideEffects` 从 `false` 设为
   `["entry.js"]`。这个入口会向控制台打印业务结果，整包声明无副作用会使 Parcel 删除该调用。
   十种工具共用这一声明，不改动入口源码或业务模块。
   在测量前将 Wake release CLI 复制到本次临时目录并核对 SHA-256。所有轮次执行同一份副本，
   其他任务重新构建仓库的 CLI 不会替换本轮使用的版本。
2. **cold** 从无产物、无构建缓存的目录启动新进程。Wake、Rspack、Rsbuild、Parcel、webpack 和
   两个 Next.js 入口启用磁盘构建缓存，计入首次写缓存的成本。其余入口不使用持久构建缓存，
   `cacheFiles` 记录为 0，编辑后仍从头打包。
3. **edit** 仅将 `input/src/core/config.js` 中的版本号从 `2026.8` 改为 `2026.9`，
   保留上一步的产物和磁盘缓存，再启动新进程。每对样本结束后清理该工具的产物和缓存。
   这是跨进程重建，无法代表开发服务器中的 HMR 或同会话增量延迟。操作系统文件缓存不清空。
4. 计时从创建子进程前到进程退出。源码生成、文件编辑、正确性检查和压缩统计均在计时外。
   每次独立构建都执行产物并逐字比较 stdout。每次框架构建都核对预渲染首页的完整业务结果。
   源码校验用 Node 同步加载 ESM，避免并发打开过多文件。编辑后的预期由直接执行修改后的源码得到，
   必须与原结果不同。预热也校验，失败立即退出。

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

## 更新文档表格

文档只接受与 Northstar 样例源码摘要和依赖图一致的 2,000 模块报告。两组各预热一轮，计时六轮，
另测三轮资源。首页同表列出十款独立构建器和两种 Next.js 构建方式，按组分别标出每列最低值。
首页的峰值内存取首次构建的三轮进程树峰值中位数，详情页分别列出首次构建和修改后重建的逐轮峰值。
可一次测两组，也可分别传入独立组和框架组的报告。若需要补测内存，第三、第四个参数分别指定
独立组、框架组的资源报告。只补测框架组时，第三个参数重复传入第一份含资源的报告。
补测须保持输入、环境和工具版本一致，导入时仅读取补测报告的资源轮。
下列命令将逐轮耗时、峰值内存和首次构建产物字节数写入 `docs/site/northstar.ts`，不会写入本机路径。
更新后核对 `docs/start/benchmark.mdx` 中的环境、工具配置与结论。

```sh
node benchmarks/bundlers/run.mjs --suite bundle --warmups 1 --runs 6 --resource-runs 3
node benchmarks/bundlers/run.mjs --suite next --warmups 1 --runs 6 --resource-runs 3
node benchmarks/bundlers/docs.mjs <bundle-report.json> <next-report.json> [bundle-resources.json] [next-resources.json]
```

[四工具 Babylon.js 生产构建基准](babylon/README.md)单独固定依赖，覆盖完整导出、按需导入、压缩以及同会话的连续更新。
