# Wake 开发服务器的真实编辑测试

## 测量范围

项目由磁盘上的入口、128 个独立副作用模块和一个调用 `module.hot.accept()` 的视图组成。每对进程用同一 Chromium 版本和新的页面、监听服务器及临时项目。每次编辑在原路径改写视图文件，触发真实文件监听、原版静默窗口、增量打包和发布、WebSocket 模块通知、版本化补丁的 HTTP 获取及执行。浏览器中的 MutationObserver 先确认按钮文本到达指定版本，再用 DOM 的 `button.click()` 同步检查新版处理器写入相同版本号。计时从 Python 开始写文件，到新版处理器的结果经 Playwright 返回。包含控制端的通信开销，不等待物理绘制或真实鼠标输入。

每个样本都必须满足以下条件。

- 只有一个模块更新通知，版本链连续，收到对应同源补丁响应，HTTP 状态为 200。
- 页面没有二次导航，初次创建的随机值保持不变，静态叶的累计副作用不变，无页面异常。
- 真实服务端报告一次重建，模块总数正确。统计时还要求每轮只更新一个模块。

`write_ns`、`ws_ns`、`http_ns`、`usable_ns` 都从同一次写入之前的单调时间开始。各自的终点为写入完成、Playwright 收到模块帧、收到补丁 HTTP 响应头、收到浏览器端新版交互结果。前几项时间已经包含在最后一项内，不可相加。`server_ms` 为 Wake 的 Rebuilt 事件给出的内部耗时，覆盖服务端重建直到安装并发出通知的部分，不含监听静默窗口。代码没有注入替换的 HMR 客户端，也没有拦截浏览器网络请求。

## 重建与执行

需要与 Wake 仓库匹配的 Rust 工具链、Cargo 本地依赖、Playwright Python 包、Chromium 和 NumPy。对两份完整源码快照分别执行下列构建命令。脚本和输出目录均使用绝对路径。每个阶段采用独立的目标目录；重新测量必须保持同一 Cargo profile、配置和工具链。

```bash
# 从 stage 对应的源码根目录执行。分别令 stage=38 和 stage=44。
export CARGO_PROFILE_DEV_DEBUG=0 CARGO_INCREMENTAL=0 CARGO_BUILD_JOBS=3
export CARGO_TARGET_DIR="$out/target-$stage"
cargo build --offline --locked -p wake_dev_server --message-format=json >"$out/$stage.jsonl"
python3 "$scripts/page_link.py" "$CARGO_TARGET_DIR/debug" "$out/page$stage" --artifacts "$out/$stage.jsonl"
```

与发布构建的编译器微基准分列。本探针使用 dev profile 的服务器与编译器。只给轻量启动程序传入 `-Copt-level=3` 和 `-Cstrip=symbols`，不会改变已经编译的依赖。

从相同的脚本目录启动测量。每个相邻进程对调换运行顺序，记录全部预热与正式样本。输出路径必须是新文件。

```bash
taskset -c 0-3 python3 page_bench.py --bin "38=$out/page38" --bin "44=$out/page44" \
    --pairs 12 --warmups 4 --edits 16 --leaves 128 --out "$out/page.jsonl"
OPENBLAS_NUM_THREADS=1 python3 page_stats.py "$out/page.jsonl" >"$out/page.csv"
```

统计剔除预热后，按进程整对抽样 4,000 次，使用各版合并样本分位数比计算相对变化及 95% 区间，种子为 440044。主指标为 usable 的 P50。P95 作为诊断，样本量不足以对 P99 作稳定推断。配置未覆盖原子重命名、真实网络、远程文件系统、组件状态保留及完整刷新等其他路径。
