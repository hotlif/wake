# Wake 微前端隔离小型对照实验

本目录只包含实验。普通 Wake 应用、Federation 加载器和 AOT DOM 都不依赖这里的代码。
在仓库根目录运行，使用已构建的 Wake CLI、npm/aot-dom/dist、Node 24 和本机 Chromium。Linux 容器须可读取 /sys/fs/cgroup/cpu.max。

```sh
export WAKE_CLI="$PWD/target/debug/wake"
export WAKE_SYSTEM_BROWSER_PATH="$(command -v chromium)"
node benchmarks/federation-worker/run.mjs
CACHE=warm node benchmarks/federation-worker/run.mjs
node benchmarks/federation-worker/summary.mjs
```

如果容器通过启动脚本运行 Chromium，WAKE_SYSTEM_BROWSER_PATH 应指向该脚本。设置 PAIRS 可缩短试跑，正式数据采用默认 12 对。两个命令分别覆盖 cold.json 和 warm.json。只想复算已有记录，可在此目录执行 `node summary.mjs`。

- scope.js 用工厂闭包为每个实例创建独立状态。isolated.js 为每个实例启动一个专用 Worker，logic.js 运行相同的 model.js。两个入口均使用 view.tsx。
- trial.js 在浏览器里做计时与正确性检查。run.mjs 在回环地址提供构建产物，逐次导航，每轮交换执行顺序。服务端记录 JS 请求，检查每对样本的计算结果。
- summary.mjs 输出中位数、Worker 数值较小的配对数、偶数和奇数轮的配对差值中位数。两组顺序反转时结果变号应谨慎解释。i = -1 属于预热。
- 实验只覆盖正常顺序请求，完成后才销毁实例。队列没有实现生产环境的超时、取消、错误恢复和背压。仅用于调研。

详细口径和局限见 [报告](report.md)。
