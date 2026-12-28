# Wake 性能审计与 Northstar 基线

2026-12-19，UTC+8。生产源码取自 `canary` 的 `f6da3251bc801f2d9774cdba6d544bf402eda53c`。
本文保留优化前的审计数据和当时的建议。两项 P0 的对照结果见 [PERFORMANCE.md 第 17 节](../PERFORMANCE.md#17-northstar-增量映射和文件监听)。
下列数字用于同口径复测，不能直接作为其他机器的毫秒预算。

## 复测和判断

在仓库根运行。需要 Node 22.15+、Rust 1.100.1 以及已下载的 Cargo 锁定依赖。

```sh
node fixtures/2k-modules/verify-project.mjs
cargo bench --locked --offline -p wake_bundler --bench northstar -- --test
cargo bench --locked --offline -p wake_bundler --bench northstar -- --save-baseline wake-base --noplot
```

[输入](../../fixtures/2k-modules/expected/project.json)是可执行的合成电商应用，有 2,000 个业务与基础模块、一个入口和 5,072 条静态边。
源码树 SHA-256 为 `6ef55f8f99061c5f427c4200af083426a4c9dd6b400855d64f8457457ba2fe3e`。
[基准](../../crates/wake_bundler/benches/northstar.rs)读取生成的 JS 放入内存文件系统，使用 Rust 库默认分配器。
每轮先写新内容，再从 `invalidate_paths` 计到 `build_current_ref` 返回。文件写入、请求构造、断言、磁盘、进程启动和浏览器渲染都在区间外。

- `edit_config` 改版本号，`edit_16_operations` 按路径排序选前 16 个 API 模块并改 URL 版本。均启用压缩、摇树和死模块删除。每次编辑都产生新内容。
- `dev_config` 和 `dev_config_map` 均关闭压缩并启用开发 JSX、CSS-in-JS 和代码分块，唯一差异是 Source Map。此对照隔离打包器成本，真实开发服务器另测。
- 每种场景先构建，编辑，与新会话冷构建逐字节核对，再恢复并核对初始输出。映射打开时还要核对映射字节，开发两组生成的脚本必须相同。每轮断言无诊断、仅加载和更新 1 或 16 个模块、其余命中、零新增模块解析、拓扑与链接计划各复用一次。
- [主 CI](../../.github/workflows/ci.yml)运行上述测试模式。[性能工作流](../../scripts/performance/run-performance.mjs)的 PR 和全量任务各生成一次输入，两端共用。基准文件、生成器、配置、校验脚本、快照、Cargo.lock 与 bench profile 参与历史身份。首次引入时只给旧版临时工作树补基准和 Cargo 注册项。相对回归策略见[测试说明](../TESTING.md#5-benchmark-门禁)。
- 在同一工作区对比下一次修改可用 `-- --baseline wake-base --noplot`。检查输入、编译器、构建选项和分配器是否相同。若耗时波动接近差异，交换运行次序再测。

## Windows x64 观测

Windows 10.0.26300，NTFS，i9-10900K，20 逻辑核，16 GiB，Node 22.15.0，npm 10.9.2。
未锁频、未清操作系统页缓存、未固定后台负载。Criterion 取每个样本的总纳秒除以迭代次数，再取样本中位数。
CI 既有百分比判定使用 Criterion 均值和置信区间。二者分开解读。
本机新增基准源文件 SHA-256 为 `40c8c59e0bb2e75f90824dfad9943cd85ebfcd1d79e471399ff0808a23fdc16f`。

### 常驻会话

每组预热 3 秒，20 个样本，两轮独立进程。括号内为计时区间的编辑次数。

| 场景 | 复测一 | 复测二 |
| --- | ---: | ---: |
| 生产，配置文件 | 10.80 ms（630） | 12.01 ms（420） |
| 生产，16 个 API 模块 | 13.36 ms（420） | 13.15 ms（420） |
| 开发，配置文件，关闭映射 | 14.40 ms（420） | 14.29 ms（420） |
| 开发，配置文件，打开映射 | 80.73 ms（80） | 80.57 ms（80） |

两次按未舍入值计算，开发映射分别增加 **66.32 和 66.28 ms**。开发组单独复跑为 14.68 / 80.44 ms。
该差额包含所有映射相关工作。未单独测量复制源码、合并映射和序列化的占比。生产组与开发组有多处选项差异，不能直接相减。

**未定位的稳定性问题。** 首次四项完整计时在 `dev_config` 收集样本时退出，Windows 返回
`0xc0000005 / STATUS_ACCESS_VIOLATION`。失败轮全部剔除。相同 bench 可执行文件单独跑开发组成功，再完整执行两轮成功。
未获得可定位调用栈，无法断定是运行环境、基准还是生产实现。复现用上面的完整计时命令，先保留失败日志及符号，再做归因。短测成功无法排除此风险。

**长会话探索。** 在加入开发对照前的生产基准上，另开进程运行每个场景，1 秒预热、15 秒目标计时、20 样本。
每 200 ms 读取一次 Windows 工作集和 PrivateUsage，限定在 Criterion 收集区间，比较首尾各五个采样的中位数。
长测使用的基准源码 SHA-256 为 `6978aa9995878d4f91f55c328602d5cdf8e97747484a80f9533f9f6ec32b77ad`。

| 场景 | 计时编辑次数 | 首尾各五个耗时样本 | 工作集 MiB | 私有提交量 MiB |
| --- | ---: | ---: | ---: | ---: |
| 1 个配置模块 | 1,470 | 11.45 → 12.39 ms | 225.39 → 228.15 | 275.11 → 288.08 |
| 16 个 API 模块 | 1,260 | 13.91 → 13.86 ms | 245.50 → 248.95 | 291.11 → 295.53 |

每个场景仅一次长测。分配器保留容量、调度波动和任务缓存均可能影响结果。未证明内存泄漏或持续性能衰减。

### 开发服务器与 Windows 文件输出

从验证过的输入副本运行 `wake dev --port <空闲端口> --ui plain --entry input/entry.js`。
Node 连接 `/__wake_live_reload` 收到 ready 后，修改版本号，等 reload，再读取 `/bundle.js` 并检查新版本。
同一进程预热两次，计时七次，每次读取后静置 120 ms。由开始写文件到 WebSocket 通知为 **192.98 ms**，
到新脚本读完为 **201.41 ms**。日志报告的重建中位数为 63 ms，各轮更新 1 个模块、命中 2,000 个。
这是 Live Reload，未计浏览器执行和绘制，也未测保留组件状态的 HMR。

另启一轮 `WAKE_TIMING=1`，后七次的 scan、codegen、emit 中位数分别为 1.4、7.9、53.8 ms。
[监听器](../../crates/wake_dev_server/src/lib.rs)每次通知后等待 75 ms 静默，连续事件会重新计时。
其余时间还可能包括系统事件投递、监听目录处理、发布与通知。不能把 193 − 63 ms 全部归因于防抖。

CLI 使用同一输入副本，复制 fixture 的 `wake.config.toml`，将 input/package.json 的 sideEffects 设为 `["entry.js"]`。
在该目录下运行 `wake bundle input/entry.js --outfile dist/out.js --platform browser --format iife --config wake.config.toml --minify`。
命中组追加 `--cache`。每次新进程，按组预热两次、计时七次、独立插桩三次、独立资源采样三次。
资源采样复用 [resources.py](../../benchmarks/bundlers/resources.py)，20 ms 间隔可能漏掉短峰。
预热执行输出与源码 oracle 一致，每轮比对 SHA-256 `35cc092647cfd38736597142de05066f2b5f44ed10cfec4a7588e3c8127c6c7f`。

| 本机 CLI | 进程耗时 | 采样峰值 RSS | scan（含 resolve） | codegen | finish |
| --- | ---: | ---: | ---: | ---: | ---: |
| 关闭持久缓存 | 180.74 ms | 163.81 MiB | 35.9 ms（25.7） | 48.3 ms | 32.9 ms |
| 持久缓存命中 | 147.85 ms | 62.98 MiB | 39.3 ms（26.2） | 6.0 ms | 34.1 ms |

`wake --version` 新进程中位数 25.83 ms。阶段与端到端分轮，不能把各项中位数相加。
同二进制在文件系统沙箱内，关闭缓存和命中分别为 262.93 和 246.68 ms。
命中组收集预开句柄等待约 60.4 ms，本机约 0.11 ms，均预开 1,536 个句柄。
两种环境按顺序运行，差异是环境敏感性的证据，不能据此给出某个系统组件的因果占比。

### 其他模块

以下为独立 Criterion 样本，预热 1 秒，目标计时 3 秒，默认 15 样本，合成图增量类 30 样本。
复测对应 crate 的 `cargo bench -p <crate> --bench <名称> -- --warm-up-time 1 --measurement-time 3 --sample-size 15 --noplot`。
输入不同，词法、解析和转译数据不能相减估算某个编译阶段。

| 测点 | 中位数 | 解释 |
| --- | ---: | --- |
| lexer / parser | 0.968 / 5.512 ms | 分别为 262,279 / 262,479 字节 |
| transpile | 11.32 ms | 42,579 字节，256 个 TSX 组件，含解析、转换和发射 |
| lint | 0.670 / 4.739 ms | 16 / 128 KiB |
| resolve_os | 冷 10.21 ms，热 10.16 µs | 每批 10 个说明符，真实文件系统，含沙箱开销 |
| engine | 90.86 / 208.86 µs | 请求 1,000 项已记忆任务，分别为未变和改变一项 |
| 合成二叉图 1k → 2k | 常驻首次 40.69 → 76.68 ms，单次 20.18 → 35.88 ms | 入口和公共依赖固定 |
| 同图编辑共享模块 | 4.95 → 8.95 ms | 规模翻倍，局部编辑耗时增加约 81% |
| 同图空通知并复制结果 | 23.79 → 45.50 µs | 直接借用已有 generation 分别约 52 和 51 ns |

### 运行时与分发

- [浏览器用例](../../npm/wake/test/federation-dynamic.browser.mjs)在本地 HTTP/2 对每轮请求模拟 300 ms 和共享 20 Mbps，
  每个策略使用独立缓存，`WAKE_FEDERATION_SAMPLES=3`。计时从导航到 mount 完成。六个实例共享同一个示例，
  并非 Crab UI 的六个独立 Avatar 模块。正常、禁用缓存、no-store 的首个与全部就绪中位数分别为
  2,351.1 / 2,351.2、2,314.0 / 2,314.0、2,339.5 / 2,339.5 ms。每轮激活 10 个唯一资源，每个正文一次，
  传输计数 10,597 字节（PerformanceResourceTiming.transferSize，包含协议开销，限这 10 个资源）。
  禁用缓存时首次资源 fetch 的开始中位数为 1,670 ms。前段还包含 HTML、测试脚本、运行时导入与 Lock，不可全部归给 Wake。
- `node npm/aot-dom/bench/reads.mjs` 的模拟 DOM 中，左值连续写入 512 次后刷新有 2 次读和 2 次写，
  右值一次更新写 129 个绑定。`node npm/aot-dom/bench/production.mjs` 的 HTML 模式首屏逐文件 Brotli 总量，
  static 716、counter 1,109、packed 12,970、todo 14,345 字节。未覆盖真实浏览器渲染帧耗时。
- 本地 Release CLI、Node 扩展、测试主机、重建的 WASM 依次为 31,461,888、30,468,608、65,508,352、8,271,528 字节。
  Northstar 单文件 JS 原始 / gzip-9 / Brotli-11 为 1,051,832 / 47,653 / 23,566 字节。
- 本地原先暂存的扩展与 WASM 哈希和复测文件不同。用通过 `npm:build:check` 的 JS、Rust release 扩展与主机、
  当前源码构建的 WASM 在临时目录重组 Windows x64 包，更新清单后按 `npm pack --dry-run --offline --ignore-scripts --json` 累加主包与平台包。
  完整版压缩 / 解包 38,704,536 / 104,803,459 字节，core 为 11,526,645 / 30,636,975 字节。
  这是本机构建估计，未计传递依赖和磁盘分配单元，未执行发布流水线或验证注册表产物。

## 下一轮建议

下面的毫秒数是按实测阶段预算乘以假定可削减比例得到的实验目标。阶段重叠，不能相加或当作已经取得的收益。

| 优先级 | 源码与建议 | 预计空间、成本和证伪条件 |
| --- | --- | --- |
| P0 | [开发映射](../../crates/wake_bundler/src/incremental/source_map.rs) 的 `attach_source_map` 为模块取出源码，`merge_bundle_map` 再复制内容并重算位置，`serialize_map` 重建偏移索引。先单独计时，再按模块内容和调试选项复用源位置、编码片段，重新计算变动后的生成偏移。 | 若消去映射差额的 25–50%，单次编辑约省 17–33 ms。成本高。若成本集中于不可复用的全局排序或序列化，应换目标。冷、热映射与脚本必须逐字节一致，覆盖换行、Unicode、列偏移和断点。 |
| P0 | [开发服务](../../crates/wake_dev_server/src/lib.rs) 分开记录首个事件、最后事件、重建、发布和通知。给单路径稳定写入尝试短静默窗，保留批量保存与重命名回退。 | 若单次保存可把 75 ms 降到 25–40 ms，理论可少等 35–50 ms。成本中等。若原子保存或连写引发重复刷新、读到半成品、漏事件或尾延迟增加则撤回。 |
| P1 | [增量构建](../../crates/wake_bundler/src/incremental.rs) 的 `refresh_stable_graph` 在锁内扫描全部 id，之后仍按 `ordered` 创建代码生成计划并按存活内容清理表。为脏 id 与计划准备增加计数，先分离路径克隆、任务校验和整包输出。 | 生产单编辑独立插桩中链接约 2 µs、codegen 约 9 ms。若减少后者 20–30%，约省 2–3 ms。成本较高。1k/2k 差异也可能来自输出长度，需固定输出大小并改变模块数复验，验证多入口、Worker、PnP 和结构变化。 |
| P1 | [解析](../../crates/wake_resolver/src/lib.rs) 在缓存探测前构造拥有所有权的 key，未命中后在锁外查文件。结合 [Windows 输出](../../crates/wake_app/src/output.rs) 分别测元数据查询、句柄、验证、写入及同步。 | 缓存命中时 resolve 26.2 ms，finish 34.1 ms。若分别减少 15%，量级约 4 和 5 ms。成本中高。命中微基准每 10 项仅 10 µs，不能仅靠改锁预测收益。文件替换、重解析点和跨进程提交保护必须保持。 |
| P1 | 对长测崩溃保留 Windows 符号及失败现场，分离新值和循环值、单线程和多线程，重复观察长会话内存。 | 成本中等，以复现率、私有内存平台值和每千次编辑增长量验收。若增长趋平，降低内存治理优先级。 |
| P2 | [编译入口](../../crates/wake_compiler/src/lib.rs) 和 [后端](../../crates/wake_compiler_core/src/lib.rs) 补同一份 TSX 的分段计时。浏览器按[加载测试](../../npm/wake/test/federation-dynamic.browser.mjs)继续拆分宿主引导和远端等待。 | 关闭缓存时 optimize 约 30 ms，若减少 10% 对应阶段约 3 ms。浏览器侧只有在确认消除一轮串行请求时才可预期约 300 ms。成本中等。测试页脚本加载、缓存策略和运行时执行应分开计。 |
| P2 | 只消费构建能力的项目验证 [wake-core](../../npm/wake-core/package.json) 兼容性。维持 AOT DOM 首屏体积和绑定写入检查。 | 本机两种安装组合压缩大小相差约 27.18 MB。需要测试主机、WASM 或完整运行时的用户不能直接切换。未观察到需要重写响应式调度的证据。 |

本轮没有测 macOS、Linux、50k 历史输入、完整业务站点或多小时驻留。上一轮 `78f949a` 的分配器和探针不同，
这里的绝对耗时不能作为该轮优化的回退判据。相关历史口径见[性能记录](../PERFORMANCE.md)。
