# AOT DOM 与 React 的对照

先看 `npm/aot-dom/bench/js-framework-benchmark/README.md`，核对指定的上游版本、依赖锁、
React Hooks 生产构建和 Chrome。该工具会在上游副本中写入条目，使用专用基准目录。
用匹配当前源码的 Wake CLI，保留优化前的生产 bundle。

**交互耗时**　在仓库根运行以下示例，尖括号替换为实际路径。只比较当前实现与 React 时省去
`--before <old-main.js>`。先用 `smoke` 替换样本数并移除 `--interleave 3` 可验证环境。

```sh
node npm/aot-dom/bench/js-framework-benchmark/run.mjs <upstream> <wake> <chrome> 18 --before <old-main.js> --react --interleave 3
```

重复传入 `--case <id>` 可以定位单项，报告时写明子集。核对 `summary.json` 中的版本、哈希、
预热与节流信息，按操作比较各实现的中位数和 p95。保留 raw 样本和交错分组信息。

**工作量**　在同一份生产产物上单独计数，核验行身份、实际移动和移除。
不要把开启计数后的耗时混入 CPU 样本。

```sh
node npm/aot-dom/bench/js-framework-benchmark/count.mjs <upstream> <wake> <run-directory>/summary.json
```

**体积**　从以上两端实际加载的资源计算，统一按文件使用 gzip 9 和 Brotli 11。
明确共享样式和 HTML 的归属。另可运行 `node npm/aot-dom/bench/production.mjs <wake>`
查看 Wake 自身静态页面、计数器等非懒加载样例的 `sizes.json`。这些样例没有配对的 React 应用，
不能用来计算两者差距。
