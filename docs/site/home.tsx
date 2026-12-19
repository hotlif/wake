import { bind, useCell, type DOMChild } from "@crab-dev/aot-dom";
import { ArrowRight, WakeMark } from "./brand";
import { Counter } from "./Counter";
import { FeatureIcon, type FeatureIconName } from "./components";

const workflows = [
  { label: "开发", command: "npx wake dev .", href: "/app/dev-server" },
  { label: "测试", command: "npx wake test src/Counter.test.tsx --environment dom", href: "/testing/dom" },
  { label: "构建", command: "npx wake build --outdir dist", href: "/app/production-build" },
];

function Waves() {
  return <svg className="wake-waves" viewBox="0 0 600 450" preserveAspectRatio="none" fill="none" stroke="currentColor" aria-hidden="true">
    {Array.from({ length: 26 }, (_, i) =>
      <path key={i} d={`M-10 ${60+i*14} C120 ${32+i*17}, 135 ${510-i*10}, 310 ${323-i*4} S480 ${135+i*16}, 610 ${42+i*13}`} />)}
    <path strokeWidth="1.5" d="M26 26h10m-5-5v10M564 26h10m-5-5v10M26 424h10m-5-5v10M564 424h10m-5-5v10" />
  </svg>;
}

export function HomeLead({ children }: { children: readonly [DOMChild, DOMChild, DOMChild] }) {
  const [current, select] = useCell(0);
  return <section className="wake-hero">
    <div className="wake-hero-copy">
      <span className="wake-kicker">由 Rust 驱动</span>
      <div className="wake-title" aria-hidden="true">Wake</div>
      <p className="wake-tagline">一体化前端开发工具链</p>
      <p className="wake-summary">用 JavaScript 和 TypeScript 构建 Web 应用。保存代码即可预览变化，用同一套工具测试组件、打包并发布应用。</p>
      <div className="wake-actions">
        <a className="wake-button wake-button-primary" href="/start/install">快速开始 <ArrowRight /></a>
        <a className="wake-button" href="/start/next-steps">阅读文档</a>
      </div>
      <div className="wake-shortcuts">
        <a href="/app/project-structure">计数器项目文件</a>
        <a href="/start/existing-project">接入已有项目</a>
      </div>
    </div>
    <div className="wake-workflow" role="group" aria-label="工作流示例">
      <Waves />
      <span className="wake-example-label">计数器项目节选</span>
      <div className="wake-switch">
        {workflows.map(({ label }, index) =>
          <button key={label} type="button" aria-pressed={bind(() => current() === index)}
            onClick={() => select(index)}>{label}</button>)}
      </div>
      {workflows.map(({ label, command, href }, index) =>
        <div key={label} className="wake-workflow-example" hidden={bind(() => current() !== index)}>
          {children[index]}
          <a className="wake-command" href={href} aria-label={command} title={label + "指南"}>
            <svg viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth="2" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
              <path d="m4 6 6 6-6 6m9 0h7" />
            </svg>
            {command}<ArrowRight />
          </a>
        </div>)}
    </div>
  </section>;
}

export function Topic({ icon, title, children }: { icon: FeatureIconName; title: string; children: DOMChild }) {
  return <div className="wake-topic">
    <strong><FeatureIcon name={icon} />{title}</strong>
    <div>{children}</div>
  </div>;
}

export function CounterPreview({ Example = Counter }: { Example?: typeof Counter }) {
  const [revision, restart] = useCell(0);
  return <div className="wake-sample">
    <div className="wake-sample-bar">
      <span>实时预览</span>
      <button type="button" title="重置示例" aria-label="重置示例" onClick={() => restart(n => n + 1)}>
        <svg viewBox="0 0 24 24" width="18" height="18" fill="none" stroke="currentColor" strokeWidth="1.9" strokeLinecap="round" strokeLinejoin="round" aria-hidden="true">
          <path d="M3 4v6h6M3.5 10a8.5 8.5 0 1 1 1.6 7.2" />
        </svg>
      </button>
    </div>
    <div className="wake-sample-body">{bind(() => <Example key={revision()} />, () => [revision()])}</div>
  </div>;
}

export function LearnLink({ href, children }: { href: string; children: DOMChild }) {
  return <a className="wake-learn" href={href}>{children}<ArrowRight /></a>;
}

export function HandbookFooter() {
  return <footer className="wake-footer">
    <a href="/" className="wake-wordmark"><WakeMark />Wake</a>
    <nav aria-label="更多文档">
      <a href="/start/next-steps">文档导览</a>
      <a href="/styles/overview">组件样式</a>
      <a href="/integration/remote-components">远程组件</a>
      <a href="/wake-docs/overview">Wake Docs</a>
      <a href="/integration/node-api">Node.js API</a>
      <a href="/start/support">支持范围</a>
      <a href="https://github.com/hotlif/wake">GitHub</a>
    </nav>
  </footer>;
}
