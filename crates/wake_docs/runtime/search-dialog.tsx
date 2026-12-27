import "./search-dialog.css";
import { bind, useEffect, useRef } from "@crab-dev/aot-dom";
import type * as UI from "@crab-dev/wake/docs";
import { text, trapDialogFocus, useDialogFocus } from "./defaults.tsx";
import { searchStatus } from "./state.mjs";

export default function DefaultSearchDialog({ search }: UI.SearchDialogProps) {
  const { open, setQuery, setActiveIndex: setActive } = search;
  const close = () => search.setOpen(false);
  const input = useRef<HTMLInputElement>(null);
  const suppressFocusRestore = useDialogFocus(() => open, input);
  useEffect(() => { void search.query; if (open) document.getElementById('wake-search-result-' + search.activeIndex)?.scrollIntoView({ block: 'nearest' }); });
  const choose = (slug: string) => { suppressFocusRestore(); search.select(slug); };
  const onKeyDown = (event: KeyboardEvent) => {
    const { results, activeIndex: active } = search;
    if (event.key === "ArrowDown") {
      event.preventDefault();
      setActive(Math.min(active + 1, Math.max(0, results.length - 1)));
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      setActive(Math.max(0, active - 1));
    } else if (event.key === "Enter" && results[active]) {
      event.preventDefault();
      choose(results[active].slug);
    }
  };
  if (!open) return null;
  return <div className="search-backdrop" role="presentation" onMouseDown={close}>
    <div id="wake-search-dialog" className="search-dialog" role="dialog" aria-modal="true" aria-label={text("Search documentation", "搜索文档")} onKeyDown={trapDialogFocus} onMouseDown={(event) => event.stopPropagation()}>
      <div className="search-input"><span className="search-icon" aria-hidden="true" /><input ref={input} value={bind(() => search.query)} onInput={(event) => { setQuery(event.currentTarget.value); setActive(0); }} onKeyDown={onKeyDown} role="combobox" aria-label={text("Search documentation", "搜索文档")} aria-autocomplete="list" aria-expanded={open} aria-controls="wake-search-results" aria-activedescendant={bind(() => search.results[search.activeIndex] ? "wake-search-result-" + search.activeIndex : undefined)} placeholder={text("Search pages, headings, commands, and props…", "搜索页面、章节、命令和属性…")} /><kbd>Esc</kbd></div>
      {() => {
        switch (searchStatus(search)) {
          case 'error': return <p className="search-message" role="alert">{search.error}</p>;
          case 'loading': return <p className="search-message" role="status">{text("Loading search index…", "正在加载搜索索引…")}</p>;
          case 'empty': return <p className="empty-search" role="status">{text("No results for", "没有找到")} “{search.query}”</p>;
          default: return null;
        }
      }}
      <div className="search-results" id="wake-search-results" role="listbox" aria-busy={bind(() => search.loading ? "true" : "false")} aria-label={text("Search results", "搜索结果")}>
        {bind(() => search.results.map((item: any, index: number) => <div id={"wake-search-result-" + index} className={bind(() => "search-result " + (index === search.activeIndex ? "active" : ""))} role="option" aria-selected={bind(() => index === search.activeIndex)} key={item.slug + index} onMouseMove={() => setActive(index)} onMouseDown={(event) => event.preventDefault()} onClick={() => choose(item.slug)}><span><strong>{item.title}</strong><small>{item.detail}</small></span><em>{item.kind}</em></div>), () => [search.results])}
      </div>
    </div>
  </div>;
}
