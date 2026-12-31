import { bind, useEffect } from "@crab-dev/aot-dom";
import type { HeaderProps, Theme } from "@crab-dev/wake/docs";
import { productIcons, ProductMark } from "./brand";
import { products, spaceFor, activeLink } from "./spaces";

const themeNames = { system: "跟随系统", light: "浅色", dark: "深色" };
const themes: Theme[] = ["light", "dark", "system"];

export function Header({ site, search, route, theme, mobileNavigation }: HeaderProps) {
  const themeLabel = () => "选择主题，当前" + themeNames[theme.theme];
  const slug = () => route.page?.slug ?? "/";
  const space = () => spaceFor(slug());
  useEffect(() => {
    const icon = document.createElement("link");
    icon.rel = "icon";
    icon.href = productIcons[space().id];
    document.head.appendChild(icon);
    return () => icon.remove();
  });
  return <header className="wake-header" data-space={bind(() => space().id)}>
    <button type="button" className="wake-launcher" popoverTarget="wake-products" aria-label="切换产品" title="切换产品">
      <svg viewBox="0 0 24 24" aria-hidden="true">
        {[5,12,19].map(x => [5,12,19].map(y => <circle key={x+"-"+y} cx={x} cy={y} r="1.7" stroke="none" fill="currentColor" />))}
      </svg>
    </button>
    <div id="wake-products" className="wake-products" popover="auto" role="group" aria-labelledby="wake-products-title">
      <div id="wake-products-title">Crab Dev</div>
      {products.map(item => <a key={item.id} href={item.id === "ui" ? item.home : route.href(item.home)}
        target={item.id === "ui" ? "_blank" : undefined} rel={item.id === "ui" ? "noopener noreferrer" : undefined}
        aria-current={bind(() => item === space() ? "true" : undefined)}
        onClick={event => event.currentTarget.parentElement?.hidePopover?.()}>
        <ProductMark id={item.id} />
        <span>
          <strong>{item.name}{item.id === "ui" && <svg width="14" height="14" className="external-link" aria-hidden="true" viewBox="0 0 16 16">
            <path d="M4 12 12 4M4.5 4H12v7.5"/>
          </svg>}</strong>
          <small>{item.description}</small>
        </span>
      </a>)}
    </div>
    <a className="wake-wordmark" href={bind(() => route.href(space().home))}
      aria-current={bind(() => slug() === space().home ? "page" : undefined)}>
      {bind(() => <ProductMark id={space().id} />, () => [space()])}
      <span>{bind(() => space().name)}</span>
    </a>
    <nav aria-label="主导航">
      {bind(() => space().links.map(link => <a key={link.slug} href={route.href(link.slug)}
        aria-current={bind(() => activeLink(space(), slug()) === link.slug ? "true" : undefined)}>{link.label}</a>), () => [space()])}
    </nav>
    <button className="wake-search" type="button" aria-label="搜索文档" aria-haspopup="dialog"
      aria-expanded={bind(() => search.open)} aria-keyshortcuts="Control+K Meta+K" onClick={() => search.setOpen(true)}>
      <svg viewBox="0 0 24 24" aria-hidden="true"><circle cx="10.7" cy="10.7" r="7.3" /><path d="m16 16 5 5" /></svg>
      <span>搜索当前文档</span><kbd>{search.shortcut}</kbd>
    </button>
    {site.repositoryUrl && <a href={site.repositoryUrl} target="_blank" rel="noreferrer" aria-label="GitHub 仓库" title="GitHub 仓库">
      <svg viewBox="0 0 24 24" aria-hidden="true">
        <path fill="currentColor" stroke="none" d="M12 .9a11.4 11.4 0 0 0-3.6 22.2c.6.1.8-.2.8-.55v-2.1c-3.2.7-3.9-1.35-3.9-1.35-.52-1.31-1.27-1.66-1.27-1.66-1.05-.72.08-.71.08-.71 1.15.08 1.77 1.18 1.77 1.18 1.02 1.76 2.69 1.25 3.35.96.11-.74.41-1.25.74-1.54-2.55-.29-5.23-1.28-5.23-5.67 0-1.25.45-2.28 1.18-3.08-.12-.29-.51-1.46.11-3.04 0 0 .96-.31 3.16 1.18a11 11 0 0 1 5.74 0c2.2-1.49 3.16-1.18 3.16-1.18.62 1.58.23 2.75.11 3.04.73.8 1.18 1.83 1.18 3.08 0 4.4-2.69 5.38-5.25 5.66.42.36.78 1.06.78 2.13v3.1c0 .35.22.66.8.55A11.4 11.4 0 0 0 12 .9Z"/>
      </svg>
    </a>}
    <button type="button" aria-label={bind(themeLabel)} title={bind(themeLabel)} popoverTarget="wake-themes">
      <svg viewBox="0 0 24 24" aria-hidden="true">
        {() => theme.theme === "system"
          ? <path d="M4 4h16a2 2 0 0 1 2 2v10H2V6a2 2 0 0 1 2-2Zm8 12v4m-5 0h10"/>
          : theme.theme === "dark"
          ? <path d="M20.8 13.2A9 9 0 1 1 10.8 3 7.3 7.3 0 0 0 20.8 13.2Z"/>
          : <><circle cx="12" cy="12" r="4.4" /><path d="M12 2v2m0 16v2M2 12h2m16 0h2M5 5l1.4 1.4m11.2 11.2L19 19M5 19l1.4-1.4M17.6 6.4 19 5"/></>}
      </svg>
    </button>
    <div className="wake-themes" id="wake-themes" popover="auto" role="group" aria-label="选择主题">
      {themes.map(mode => <button key={mode} type="button" aria-pressed={bind(() => mode === theme.theme)}
        popoverTarget="wake-themes" popoverTargetAction="hide" onClick={() => theme.setTheme(mode)}>
        {themeNames[mode]}
      </button>)}
    </div>
    <button type="button" className="wake-menu" aria-label="打开导航" aria-haspopup="dialog"
      aria-expanded={bind(() => mobileNavigation.open)} onClick={() => mobileNavigation.setOpen(true)}>
      <svg viewBox="0 0 24 24" aria-hidden="true"><path d="M3 6h18M3 12h18M3 18h18" /></svg>
    </button>
  </header>;
}
