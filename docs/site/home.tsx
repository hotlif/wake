import { bind, useCell, type DOMChild } from "@crab-dev/aot-dom";
import { ArrowRight, WakeMark } from "./brand";
import { Counter } from "./Counter";

// Two ribbons, drawn from the edges inwards so their centres can fade behind the text.
function Waves() {
  const strands = Array.from({ length: 36 }, (_, i) => i / 35);
  return <svg className="wake-waves" viewBox="0 0 1440 520" preserveAspectRatio="none" fill="none" aria-hidden="true">
    <defs>
      <linearGradient id="wave-ink" x1="0" y1="0" x2="0" y2="1">
        <stop stopColor="#36c8ff" />
        <stop offset=".56" stopColor="#477dff" />
        <stop offset="1" stopColor="#947bff" />
      </linearGradient>
    </defs>
    <g stroke="url(#wave-ink)" strokeWidth="1.2">
      {strands.map(t => <path key={t}
        d={`M-20 ${122 + 237*t} C 156 ${145 + 308*t}, 175 ${492 - 369*t}, 369 ${360 - 76*t} S 552 267, 665 346`} />)}
      {strands.map(t => <path key={t}
        d={`M1460 ${109 + 231*t} C 1260 ${122 + 332*t}, 1253 ${501 - 415*t}, 1068 ${331 - 50*t} S 889 349, 759 336`} />)}
    </g>
    <g stroke="currentColor" strokeWidth="1.6">
      <path d="M240 132h12m-6-6v12M78 402h10m-5-5v10M1309 107h10m-5-5v10M1130 422h12m-6-6v12" />
    </g>
    <g fill="currentColor">
      <circle cx="125" cy="103" r="2.5" /><circle cx="366" cy="214" r="3" />
      <circle cx="254" cy="417" r="2" /><circle cx="1145" cy="146" r="3" />
      <circle cx="1330" cy="386" r="2.5" /><circle cx="1040" cy="396" r="2" />
    </g>
  </svg>;
}

export function HomeLead() {
  return <section className="wake-hero">
    <Waves />
    <div className="wake-hero-copy">
      <WakeMark />
      <div className="wake-title" aria-hidden="true">Wake</div>
      <p className="wake-tagline">一体化前端开发工具链</p>
      <p className="wake-summary">用 JavaScript 和 TypeScript <span>开发、测试并发布 Web 应用。</span></p>
      <div className="wake-actions">
        <a className="wake-button wake-button-primary" href="/start/install">快速开始 <ArrowRight /></a>
        <a className="wake-button" href="/start/next-steps">
          <svg viewBox="0 0 24 24" width="19" height="19" stroke="currentColor" strokeWidth="1.8" strokeLinejoin="round" fill="none" aria-hidden="true">
            <path d="M12 6Q8 3 2 5v14q6-2 10 1 4-3 10-1V5q-6-2-10 1Zm0 0v14" />
          </svg>
          阅读文档
        </a>
      </div>
    </div>
  </section>;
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
      <a href="/integration/overview">Node.js API</a>
      <a href="/start/support">支持范围</a>
      <a href="https://github.com/hotlif/wake">GitHub</a>
    </nav>
  </footer>;
}
