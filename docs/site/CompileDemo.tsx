import { useCell, useEffect, useRef, type DOMChild } from "@crab-dev/aot-dom";
import { CounterPreview } from "./home";
import { Counter } from "./Counter";
import { transformCode } from "./compileMotion";

const rewrites = [
  { name: "标签", title: "把按钮标签改写为函数调用",
    detail: '按钮有固定文字和动态数字两个子节点。编译器选用 jsxs，把标签名 "button" 作为第一个参数。' },
  { name: "事件", title: "点击时，调用 count()",
    detail: "onClick 变成属性。回调里的 count 补上括号，这样每次点击都会读取当时的计数。" },
  { name: "子节点", title: "把文字和数字放进 children",
    detail: "固定文字变成字符串。这里的 count 保留为读取函数，挂载时才能把它绑定到数字文本。" },
  { name: "产物", title: "同一个状态，两种读法",
    detail: "对照 Counter.js，事件回调用 count() 读取当前值，children 用 count 建立持续的绑定。" },
];

const steps = [
  {
    name: "解析 TSX", title: "找到变化的部分",
    detail: "编译器从 useState 找到 count 的两处用法。点击回调要读它，按钮里的数字也要读它。",
  },
  { name: "生成代码" },
  {
    name: "首次挂载", title: "把状态绑定到数字",
    detail: "Counter() 创建按钮并注册点击事件。运行时读取 count，把这个状态与数字所在的文本节点关联起来。",
  },
  {
    name: "写入状态", title: "点击后先写入新值",
    detail: "setCount 同步更新计数，通知文本绑定。同一轮的多次写入可以合并到一次微任务中提交。",
  },
  {
    name: "更新文本", title: "只更新一个文本节点",
    detail: "微任务把新数字写入原节点的 Text.data。按钮和固定文字保持不变，Counter() 无需再次执行。",
  },
];

type Change = { before: number; after: number; reused: boolean };

// Two halves leave room for the live button, even in the narrow preview.
function Signal() {
  return <svg className="compile-signal" viewBox="0 0 200 100" preserveAspectRatio="none" fill="none" aria-hidden="true">
    {Array.from({ length: 12 }, (_, i) => {
      const path = "M0 " + (13 + i * 6.7) + " C70 " + (107 - i * 10) + " 111 " + (24 + i * 5) + " 200 50";
      return <path key={i} d={path} vectorEffect="non-scaling-stroke" />;
    })}
  </svg>;
}

type Playback = "playing" | "paused" | "selected" | "done";

export function CompileDemo({ children }: { children: readonly [DOMChild, DOMChild] }) {
  const scene = useRef<HTMLDivElement>(null);
  const [step, setStep] = useCell(0);
  const [phase, setPhase] = useCell(0);
  const [playback, setPlayback] = useCell<Playback>("done");
  const [visible, setVisible] = useCell(false);
  const [calls, setCalls] = useCell(0);
  const [change, setChange] = useCell<Change | null>(null);
  let automatic = false;
  let motion: MediaQueryList | undefined;
  let previous = -1;

  useEffect(() => {
    if (step() !== 1) {
      previous = -1;
      return;
    }
    if (scene.current) transformCode(scene.current, phase(), previous);
    previous = phase();
  });

  // The tutorial counter stays unmodified. Count its calls for the current mount.
  const TracedCounter = new Proxy(Counter, {
    apply(target, receiver, args) {
      setCalls(n => n + 1);
      return Reflect.apply(target, receiver, args);
    },
  });

  useEffect(() => {
    const panel = scene.current;
    if (!panel || typeof CSSAnimation === "undefined") return;
    motion = matchMedia("(prefers-reduced-motion: reduce)");
    function preference() {
      automatic = false;
      setPlayback("done");
      setStep(change() ? 4 : 2);
    }
    if (motion.matches) preference();
    else {
      automatic = true;
      setPlayback("playing");
    }
    motion.addEventListener("change", preference);
    let inView = typeof IntersectionObserver === "undefined";
    const sync = () => setVisible(inView && !document.hidden);
    const observer = inView ? undefined : new IntersectionObserver(([entry]) => {
      inView = entry.intersectionRatio >= .35;
      sync();
    }, { threshold: .35 });
    observer?.observe(panel);
    sync();
    document.addEventListener("visibilitychange", sync);
    return () => {
      observer?.disconnect();
      motion?.removeEventListener("change", preference);
      document.removeEventListener("visibilitychange", sync);
    };
  }, []);

  function select(index: number) {
    automatic = false;
    if (index === 1) {
      setPhase(0);
      setPlayback(motion && !motion.matches ? "playing" : "selected");
    } else setPlayback("selected");
    setStep(index);
  }

  function seek(index: number) {
    automatic = false;
    setPhase(index);
    setPlayback("selected");
  }

  function toggle() {
    if (playback() === "done") setStep(0);
    setPlayback(playback() === "playing" ? "paused" : "playing");
  }

  function advance(index: number) {
    if (index !== step() || playback() !== "playing") return;
    if (index === 1 && phase() < rewrites.length - 1) {
      setPhase(phase() + 1);
    } else if (index === 0) {
      setPhase(0);
      setStep(1);
    } else if (index === 2 && automatic) {
      scene.current?.querySelector<HTMLButtonElement>(".wake-sample-body button")?.click();
    } else if (index === steps.length - 1) setPlayback("done");
    else setStep(index + 1);
  }

  function followClick(event: MouseEvent) {
    const button = (event.target as Element).closest("button");
    if (!button) return;
    automatic = false;
    if (button.closest(".wake-sample-bar")) {
      setChange(null);
      setStep(2);
      setPlayback("done");
      return;
    }
    // Chrome may flush the button update before the parent click handler runs.
    const label = button.firstChild;
    const text = button.lastChild;
    const before = change()?.after ?? 0;
    queueMicrotask(() => {
      const panel = scene.current;
      const current = panel?.querySelector(".wake-sample-body button");
      if (!panel || !current) return;
      const after = Number(current.lastChild?.textContent);
      if (before === after) return;
      setChange({ before, after, reused: current === button && label === current.firstChild && text === current.lastChild });
      if (!motion || motion.matches) {
        setStep(4);
        setPlayback("done");
        return;
      }
      if (step() === 3) {
        for (const animation of panel.getAnimations({ subtree: true })) {
          if (animation instanceof CSSAnimation && animation.animationName.startsWith("compile-")) animation.currentTime = 0;
        }
      }
      setStep(3);
      setPlayback("playing");
    });
  }

  return <div className="wake-compile" ref={scene} role="group" aria-label="AOT DOM 编译与更新"
    data-code={step() === 0 ? "tsx" : step() === 1 ? "morph" : "js"} data-phase={phase()}
    data-step={step()} data-running={visible() && playback() === "playing" ? "yes" : "no"}
    data-done={playback() === "done" || playback() === "selected" ? "yes" : "no"}>
    <div className="compile-scene">
      <div className="compile-editor">
        <div className="compile-code" aria-hidden={step() !== 0}>{children[0]}</div>
        <div className="compile-morph code-block" data-line-numbers="true" aria-hidden={step() !== 1}>
          <div className="compile-phases" role="group" aria-label="代码转换">
            <strong>转换示意</strong>
            {rewrites.map(({ name }, i) => <button type="button" key={name} aria-current={phase() === i ? "step" : undefined}
              onClick={() => seek(i)}>{name}</button>)}
          </div>
          <pre><code /></pre>
          <div className="compile-note" hidden={phase() !== 3}>编译产物节选，已简化模块引用。</div>
        </div>
        <div className="compile-generated" aria-hidden={step() < 2}>
          {children[1]}
          <div className="compile-note">编译产物节选，已简化模块引用。</div>
        </div>
      </div>
      <div className="compile-preview" onClickCapture={(event: MouseEvent) => {
        // Reset before the target listener remounts the counter.
        if ((event.target as Element).closest(".wake-sample-bar button")) setCalls(0);
      }} onClick={followClick}>
        <CounterPreview Example={TracedCounter} />
        <div className="compile-overlay">
          <Signal /><Signal />
          <div className="compile-binding" role="status" aria-label="当前绑定值">
            count = <b>{step() === 3 && change() ? change()?.before + " → " : ""}{change()?.after ?? 0}</b>
          </div>
          <svg className="compile-link" viewBox="0 0 60 52" fill="none" aria-hidden="true">
            <path d="M6 2v7q0 14 14 14h19q14 0 14 14v10" />
            <path className="compile-pulse" pathLength="100" d="M6 2v7q0 14 14 14h19q14 0 14 14v10" />
            <circle cx="53" cy="47" r="4" />
          </svg>
          {/* Match the digit width without wrapping or replacing the actual Text node. */}
          <span className="compile-digits" aria-hidden="true">{change()?.after ?? 0}</span>
          <div className="compile-stat">组件执行 <b>{calls()}</b> 次
            {change()?.reused ? <span>已复用原节点</span> : null}
          </div>
        </div>
      </div>
    </div>
    <div className="compile-controls">
      <div className="compile-steps" role="group" aria-label="演示步骤">
        {steps.map(({ name }, i) => <button type="button" key={name} aria-label={name}
          data-past={step() > i} aria-current={step() === i ? "step" : undefined} onClick={() => select(i)}>
          <span>{name}</span>
          {i === 1 ? <span className="compile-segments" aria-hidden="true">
            {rewrites.map((part, j) => <i key={part.name} data-current={phase() === j} data-past={phase() > j}
              onAnimationEnd={() => advance(i)} />)}
          </span> : <i aria-hidden="true" onAnimationEnd={() => advance(i)} />}
        </button>)}
      </div>
      <button type="button" className="compile-toggle" onClick={toggle}
        aria-label={playback() === "done" ? "重播演示" : playback() === "playing" ? "暂停演示" : "继续演示"}>
        <svg width="18" height="18" viewBox="0 0 24 24" fill="currentColor" aria-hidden="true">
          <path d={playback() === "done" ? "M5 6a9 9 0 1 1-2 9h2.6A6.5 6.5 0 1 0 7 7.8L10 11H2V3Z"
            : playback() === "playing" ? "M5 4h5v16H5zM14 4h5v16h-5z" : "M6 3l15 9-15 9z"} />
        </svg>
      </button>
    </div>
    <div className="compile-explanation" aria-live="polite">
      <strong>{step() === 1 ? rewrites[phase()].title : steps[step()].title}</strong>
      <span>{step() === 1 ? rewrites[phase()].detail : steps[step()].detail}</span>
    </div>
  </div>;
}
