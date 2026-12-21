# 全量订单页基准

在仓库根目录运行。先构建 `@crab-dev/aot-dom` 的模块产物。脚本默认使用 `target/debug/wake`，
可以通过 `WAKE_CLI` 指定另一个可执行文件。第二个参数是已安装 `puppeteer-core` 的项目目录，
可复用 js-framework-benchmark 的 `webdriver-ts` 目录。验证环境使用 puppeteer-core 25.3.0。

```sh
node npm/aot-dom/bench/orders/run.mjs /path/to/chrome /path/to/webdriver-ts > before.json
node npm/aot-dom/bench/orders/run.mjs /path/to/chrome /path/to/webdriver-ts /path/to/reference/dist > paired.json
node npm/aot-dom/bench/orders/run.mjs /path/to/chrome /path/to/webdriver-ts /path/to/reference/dist /path/to/current/dist --stress > stress.json
```

第一次输出的 `dir/current/dist` 是第二次命令的对照目录。保留该目录，修改运行时后重新构建模块再跑第二条。
将环境变量 `REVERSE` 设为 `1` 再跑一次，交换两版开始顺序。比较运行时成本时要保持 TSX、样式、编译器和浏览器一致。

页面使用完整列表。每条订单都挂载按钮和输入框，按键保留节点。备注按订单 ID 存放，筛选后可以恢复。
自然文档流决定位置。让 `keyed` 直接读取不可变记录，避免在重排时为每行构造带有新位置的对象。
订单页在列表容器上监听点击和输入，通过事件目标定位订单 ID。订单号由单个文本节点显示。
普通模式会验证原生键盘激活、选区、筛选后的编辑内容和倒序属性写入次数。
对本次构建的页面还会比较挂载千行与清空后的监听器数量，检查监听器数量是否随行数增长。

## 三引擎首次创建和筛选恢复

准备装有 Playwright 的项目目录和与其版本对应的 Firefox、WebKit 引擎。
本地验证使用 Playwright 1.61.1 和系统 Chrome。传入上一步保留的两个生产目录。

```sh
CHECK_TEMPLATES=1 node npm/aot-dom/bench/orders/engines.mjs /path/to/project /path/to/chrome /path/to/reference/dist /path/to/current/dist > first.json
REVERSE=1 CHECK_TEMPLATES=1 node npm/aot-dom/bench/orders/engines.mjs /path/to/project /path/to/chrome /path/to/reference/dist /path/to/current/dist > second.json
node npm/aot-dom/bench/orders/summarize-engines.mjs first.json second.json > summary.json
```

默认每种模式在新页面测六次，复用浏览器进程和上下文，不含浏览器启动和导航。
`ROUNDS` 控制次数，`ENGINES` 可取逗号分隔的 `chromium,firefox,webkit`。
对照组与候选组交替，普通与分批也交换先后。分批创建预算为 1,024 行，清空为 3,072 行。
候选订单页的分批加载和恢复在同一批长上限内启用 `frameBudgetMs: 50`。
支持 `Element.moveBefore` 时，分批倒序使用 64 毫秒目标。缺少原子移动能力时，
移动需要断开再连接子树。此时仅在已有列表的恢复过程中或恢复完成后首次帧回调之前接续倒序时，
使用 80 毫秒目标。独立倒序、已经过帧回调的倒序仍用固定批长。帧回调只清除恢复标记，
不会延后完成信号或触发下一次提交。两条路径保持相同的批长上限。筛选和清空使用固定批长。
每次创建后再筛至 3,334 行，独立测量恢复到 10,000 行的区间。验证全部保留节点的身份、
每一行的顺序和最终滚动高度。`restore` 包含恢复耗时、帧间隔和长任务。
`elapsed` 从点击到完成后的动画帧，`maxGap` 为期间最大的帧回调间隔。
这两项包含等待和浏览器渲染的影响，不能当作脚本执行时长。分批的 `script` 只计启动请求。
浏览器没有 Long Tasks API 时 `tasks` 为 null。用两次运行同一构建、模式和引擎的全部样本计算中位数。
汇总脚本校验构建指纹、版本、相反起始顺序和配对完整性。`pairedGap` 是同一轮分批与普通耗时差的中位数，
与两组中位数直接相减可能不同。负数表示这一组样本的分批模式较快。

### Chrome 鼠标选中

用上面的两条命令分别设置 `SCENARIO=input ENGINES=chromium ROUNDS=24`，第二次仍加 `REVERSE=1`，
再运行同一汇总命令。轮数必须为偶数。每两个新页面分别测空闲时和筛选恢复期间点击第一行。
每对页面后交换版本顺序。每个版本、每种状态在两次运行中合计得到 24 个观测。
用 Playwright 移动鼠标、按下和松开，检查可信点击、实际焦点、选中项唯一、恢复结束后仍有万行。
恢复组还验证按下时列表正在更新。普通脚本点击的耗时不能与此组混用。

单位为毫秒，分位数取向上取整的样本秩。Chrome 的 `firstInput` 是首个 pointerdown 的 Event Timing
时长，包含到下一次绘制的等待。`downQueue` 和 `queue` 分别从按下、点击的事件时间戳计到目标监听器。
`dom` 从 click 时间戳计到观察到 aria-pressed 更新，`frame` 和 `following` 计到此后两次帧回调，
不能据此确定像素呈现时间。`pressToDom` 和 `pressToFrame` 从 pointerdown 起算，包含自动化驱动
在按下后发出松开指令的时间。按交互 ID 和事件时间关联 click，16 ms 上报阈值以下可能没有记录，
因此只汇总匹配数量和已上报的最大时长，缺失值不按零计入分位数。这组数据不能代表真实用户 INP。

### Chrome GPU 呈现测量

将上述两次运行的环境变量改为 `SCENARIO=gpu ENGINES=chromium ROUNDS=24`，第二次仍设置
`REVERSE=1`，再用同一汇总命令。该场景单独启用 GPU，记录实际渲染后端，要求硬件合成和光栅化，
拒绝已知软件渲染器，汇总前核对两次的设备信息。每版先预热一页，再在不同页面交替测试空闲和恢复中点击。
驱动在按下前依次延迟 0、8、4、12、2、10、6、14 毫秒并循环，两版延迟相同，等待本身不计入输入耗时。

从 Chrome 跟踪的 EventTiming 配对 click 起止记录，核验交互 ID、起始时间、进程、线程与提交完成时间。
仅截取真实鼠标输入附近的跟踪，跟踪开销只在相同设置下比较。原始事件随样本保存，汇总时重新检查。
`pressToPresentation` 从 pointerdown 计到 click 对应的呈现端点，包含驱动松开鼠标前的间隔。
`clickToPresentation` 从 click 起算，可拆分为 `clickToCommit` 和 `commitToPresentation`。
这里的提交指浏览器渲染提交。Chrome 的呈现端点不等于物理显示器发光时间。

另用 `SCENARIO=pipeline` 在相同硬件上单独采集合成跟踪。按原始时间戳关联鼠标松开与 click，
检查 InputLatency 的同进程、线程、ID 端点及各阶段先后，不能匹配时拒绝汇总。
`commitToRendererSwap`、`rendererToDisplay`、`displayToGpuSwap`、`swap`、`swapToPresentation`
依次从提交完成计到渲染器交换、显示合成器收帧、GPU 交换开始、交换结束和 EventTiming 呈现端点。
`rasterTasks` 只统计该渲染进程在提交完成至渲染器交换之间启动的 RasterTask 数量，
`rasterWork` 为这些任务的时长之和（毫秒）。它们可能并行，可能来自其他图层或帧，
不能当作上述串行区间的一部分相加。诊断跟踪开销不同，和 `gpu` 场景分开报告。

另设 `SCENARIO=frames`，在 pipeline 基础上采集同一渲染进程中合成器的帧记录。
同一个呈现时间可以对应多个帧记录，局部 ID 也可重复使用。要求选中的记录同时包含覆盖 click
提交时间的 Commit、激活、合成帧送出、相同交换结束及呈现端点。再按线程、帧序号、帧开始时间
查找 Scheduler::BeginImplFrame 的原始 `deadline_us`。缺失或歧义时拒绝本次测量。
`commitToActivation` 计到激活完成，`activationToSubmit` 计到合成帧送出，单位毫秒。
`commitLate`、`activationLate`、`submitLate` 分别统计三个端点晚于原始帧截止时间的次数。
该时间属于 BeginFrame 参数，合成器可以重新调度，不能据此直接认定丢帧或物理显示延迟。

独立的计数轮次拦截宿主调用，验证万行实体、控件、总高度、倒序身份、草稿、选区、筛选恢复以及清空和创建的中断。
`CHECK_TEMPLATES=1` 要求候选构建实际调用克隆并且直接创建的元素少于 1,000 个。
恢复时还要求克隆的行根总数恰好为 6,666。156 个完整区段各有 42 或 43 个缺失行，
可以在多个短缺口之间共用一次 32 行的空模板克隆，每段减少 31 次调用。尾段不足一组，
合计调用 1,830 次。克隆按缺口绑定、插入，原有订单和控件保留。计数轮次记录每批的行数变化，
每次克隆片段按片段中的元素数计入，包括之后被丢弃的未绑定行。请将调用次数与克隆行数分别解读。
克隆也会产生实体节点，这些计数不代表浏览器的总分配量。
同时设置 `CHECK_SECTIONS=1` 可以检查候选订单页。支持原子移动时，分批万行倒序后全部 157 个
区段容器保持原位。其余宿主要求订单直接挂在区段下。两条路径都验证订单的直接父节点、
倒序中断后恢复的节点顺序和焦点。筛选恢复期间要求脚本调用 `createDocumentFragment` 和
`createTextNode('')` 的次数均为零。浏览器内部处理多个插入参数仍可能创建临时片段。

缺少原子移动时，额外在独立交互轮中检查 `routes`。记录独立倒序、恢复完成时立即倒序、
恢复经过帧回调后再倒序的首批帧探针数量，预期依次为 0、1、0。该检查不参与计时。

在 `CHECK_SECTIONS=1` 的基础上增加 `CHECK_DISPOSAL=1`，对候选页的独立计数轮做三项检查。

- 首次选中、重复选中同一行、跨区段改选分别发生 2、0、4 次属性写入，只更新行样式与按钮的按下状态。
- 从筛选结果恢复时，每个区段仍在原位，无须读取内容容器的 `parentNode`。
- 倒序中断并恢复后，第一批清空按区段移除，订单行自身的 `Element.remove()` 调用为零。此计数不包括浏览器断开子树的内部成本。

## 直接倒序与连续提交

为上面的两次 `engines.mjs` 命令设置同一个 `SCENARIO`，仍用 `summarize-engines.mjs` 汇总。
省略时使用前述标准测试。`direct` 和 `chain` 只测分批模式，每个样本重新创建页面并完成万行挂载。
这两种模式跳过单独的计数轮，必须另外运行标准测试来检查克隆和交互。

- `SCENARIO=direct` 测挂载稳定后直接倒序，校验倒序前后全部节点的身份。
- `SCENARIO=chain` 先筛选到 3,334 行，测从恢复到倒序完成的整个区间。
  观察列表的 `aria-busy`，在恢复提交结束的微任务中触发倒序，中间不等帧也不读取布局。
  最后核对原来保留的 3,334 个节点、全部订单顺序和总高度。

`restoreCommit` 是开始恢复到发起倒序的时间，直接倒序时为零。
`reverseCommit` 计到倒序最后一次提交，`reverse` 再覆盖完成后的帧回调。
`elapsed`、`maxGap` 和 `tasks` 覆盖整段操作。`reverseGap` 统计倒序开始后收到的帧回调的最大间隔，
完整计入跨过操作分界的那一帧。恢复尚未完成的渲染可能落在倒序区间。
`restoreGap` 为分界前最大帧间隔，`handoffGap` 为跨过分界的间隔，`afterGap` 为此后最大帧间隔。
直接倒序时第一项为零，第二项为首帧间隔。汇总前验证每个样本的最大值与这三段一致。
逐个样本的 `elapsed` 等于 `restoreCommit` 加 `reverse`，分别取中位数后不一定相等。
`run.mjs --stress` 会在两次操作之间等待帧并检查高度，适合比较预热后的连续多轮操作。

## 浏览器布局与分组

订单按创建时的连续 ID 范围组成每组最多 64 行的稳定区段。逻辑区段按 ID 维护各自的内容容器，
内层 `keyed` 在原父节点内增删或移动订单。筛选时只改变组内成员，倒序时同时反转区段和组内顺序。
选中项变动先定位区段，只有当前选中区段的内层列表需要订阅订单号。

支持原子移动时，订单页分别维护逻辑区段和负责高度的区段容器。前者通过 `createPortal` 在共用的离线片段内创建内容容器与订单行，
通过 ref 登记容器，卸载时由同一作用域一并释放。后者按位置或原区段复用。
每次只登记新增和交换的内容容器。同一位置仅改变数量的区段只更新高度。
仅当两个区段恰好互换时，才允许在布局副作用中交换内容容器，
保留外层布局框。普通模式还要求高度匹配，从而避免倒序写入样式。
增删和更长的置换环沿用按键移动。缺少原子移动能力时，直接在按键复用的区段内渲染，
省去额外的内容容器，由键控列表保留焦点。这个策略依赖订单页已知的分组和行高，只在应用内使用。

列宽规则在表头按位置匹配，订单行按子元素类型及相邻关系匹配，避免给所有行应用按序号匹配的规则。
更改订单行的列顺序或元素类型时，应一并检查表头和行的列宽。

区段容器使用 `role="presentation"` 和 `content-visibility:auto`。根据实际成员数与共享的 40 px
行高设置区段高度，覆盖不足一组的末尾和筛选结果。浏览器可以跳过屏外
子树的部分布局和绘制。不支持该样式时沿用自然布局。没有滚动监听、占位行或按视口卸载节点。
任意跨组排序无法保证此处的父节点身份，仍应使用平铺的 `keyed`。

页面的 `--batch` 与 `--clear-batch` 以订单数表示预算。每批完整处理若干区段，向下取整。
当预算小于 64，区段按较小的预算划分。运行时收到的 `batchSize` 以区段为单位。
例如万行按 64 行分成 157 组，1,024 项倒序每批最多处理 16 组，3,072 项清空每批移除 48 组。
区段边界与不满一组的行会影响中间顺序和每批实际改变的行数。
普通模式对本次构建的页面还会验证跨组 Tab、键盘选中、筛选后两次倒序及恢复时的滚动高度。

## 万行连续操作

`--stress` 只跑万行规模，每版预热两轮，交替采集六轮，再单独录制一轮万行跟踪。
创建、选中、筛选、恢复、倒序、清空均在同一页面顺序执行，计时期间不强制 GC。
第四个位置参数可直接指定已构建的当前产物，方便重放固定版本。两个目录应为可信本地构建。
用 `REVERSE=1` 交换开始顺序复测，比较两次测量的中位数与原始分布。
此模式不额外采集堆，完整检查仍需运行普通模式。

每轮的 `tasks` 来自浏览器 Long Tasks API，记录超过长任务阈值的主线程任务。
其中 `startTime` 与操作的 `start` 使用同一页面时间原点。一个任务可能包含脚本、样式和布局。
跟踪轮次的 `times` 供对照 GC 与渲染事件，不能并入主计时样本。

## 分批提交对照

先运行普通模式。把输出的 `dir/current/dist` 同时作为两个位置参数，保证同一份生产 JS 和 HTML。

```sh
node npm/aot-dom/bench/orders/run.mjs /path/to/chrome /path/to/webdriver-ts /path/to/dist /path/to/dist --stress --batch=1024 > paired.json
REVERSE=1 node npm/aot-dom/bench/orders/run.mjs /path/to/chrome /path/to/webdriver-ts /path/to/dist /path/to/dist --stress --batch=1024 > reversed.json
node npm/aot-dom/bench/orders/summarize.mjs paired.json reversed.json
```

默认只有 `current` 页面通过查询参数启用分批模式。`reference` 使用同一列表的普通 `set`。
比较两个版本的分批性能时，分别传入旧版和新版的产物目录，在两个方向都加 `--both`，
让两页使用相同的分批参数。汇总命令会分别核对两份产物，禁止混用两种比较方式。
应用结构或 CSS 同时变化时，结果反映整页差异，不能单独归因于调度器。
`--clear-batch=3072` 可单独改变清空的批长，其他操作继续使用 `--batch`。
`--smoke` 跳过预热，仅采一轮用于定位问题。两种批长均小于万行时还单独输入备注并验证每批倒序的行身份、
焦点和反向选区。还会切换选中项，跳转到列表首尾及组边界，验证原按钮可命中。`reveal` 包含
跳转、等待两次帧回调和命中测试的时间。随后在第一批清空与下一批之间用计时器触发加载，
确认旧任务不会改写新结果。交互检查独立于计时样本。

分批时 `script` 只包含启动请求和首个微任务。用 `maxGap` 比较操作期间连续动画帧回调间隔的最大值，
用 `frame` 观察完整耗时。分批模式等待 `aria-busy` 恢复为 false 后再等一次动画帧，覆盖最后一批的渲染机会。
`frames` 为仍在等待时的回调次数，`first` 为首个这样的回调距启动的毫秒数。回调不证明像素已呈现。
结合 `tasks` 查看每轮数量、最长时长和累计时长。切短单次任务可能同时增加总时长和任务数量。

汇总命令要求两次浏览器版本、批长与产物一致且开始顺序相反。它输出每组 12 个样本的中位数。
`above50ms` 为每轮各个任务超出 50 ms 的部分之和再取中位数。`affected` 为观察到长任务的样本数。
`worstTask` 取全部样本最大值，`longestTask` 取各次最大值的中位数。长任务按时间窗相交归属，
0 只表示没有记录到达到阈值的任务。跨窗口的任务会计入两个操作，整轮统计只计算一次。

## 结果字段

- `samples` 包含创建、选中、筛选、恢复、倒序和清空。两种规模分别预热 2 轮，再交错采样 8 轮和 3 轮。
  普通模式的 `script` 计到页面内点击后的微任务，`frame` 计到下次 requestAnimationFrame 回调。二者单位为毫秒，均不能代替实际呈现时间或 INP。
- `traces` 来自另行录制的 3 轮千行操作或 1 轮万行操作。统计起止标记间在渲染器主线程上开始的 Layout、UpdateLayoutTree、PrePaint、Paint 和 MajorGC/MinorGC 事件时长。
  保留原始压缩跟踪文件。各类事件可能嵌套，不能直接相加估算总耗时。
- `memory` 在清空后每隔 5 轮采样，累计 20 轮。CDP 强制 GC 后读取 JS 堆、文档、节点和事件监听器计数。JS 堆不含全部原生 DOM 内存。
- `interaction` 单独验证实际鼠标滚轮、60 帧程序滚动、命中测试、键盘 End、焦点、反向选区及备注恢复。
  在滚动后倒序期间计数属性变动。当前页面应为零，移动节点仍会产生结构变动。最后记录挂载千行时的堆和 DOM 计数。

测试使用无头 Chrome、1280×800 视口和本地回环服务，除 GPU 呈现场景外关闭 GPU。不同硬件、浏览器版本、后台负载和显示刷新率都会影响时间。
耗时用于诊断，适合回归检查的是 DOM 身份、完整行数、交互和操作计数。
