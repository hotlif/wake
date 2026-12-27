import "./header.css";
import { bind } from "@crab-dev/aot-dom";
import type * as UI from "@crab-dev/wake/docs";
import { Logo, text } from "./defaults.tsx";

export function DefaultHeader({ site, theme, search, mobileNavigation }: UI.HeaderProps) {
  return <header className="topbar">
    <button type="button" className="mobile-menu icon-button" aria-haspopup="dialog" aria-expanded={bind(() => mobileNavigation.open)} aria-controls="wake-docs-drawer" onClick={() => mobileNavigation.setOpen(true)} aria-label={text('Open navigation', '打开导航')}>☰</button>
    <Logo />
    <div className="topbar-actions">
      <button type="button" className="search-trigger" aria-haspopup="dialog" aria-expanded={bind(() => search.open)} aria-controls="wake-search-dialog" aria-keyshortcuts="Control+K Meta+K" onClick={() => search.setOpen(true)}><span><span className="search-icon" aria-hidden="true" />{text('Search', '搜索')}</span><kbd>{search.shortcut}</kbd></button>
      {site.repositoryUrl && <a className="icon-link" href={site.repositoryUrl} target="_blank" rel="noreferrer" aria-label={text('Repository', '代码仓库')}>↗</a>}
      {bind(() => <ThemeButton theme={theme.theme} setTheme={theme.setTheme} />, () => [theme.theme])}
    </div>
  </header>;
}
type Theme = UI.Theme;
function ThemeButton({ theme, setTheme }: { theme: Theme; setTheme: (theme: Theme) => void }) {
  const next: Record<Theme, Theme> = { system: "light", light: "dark", dark: "system" };
  const icon = theme === "light" ? "☀" : theme === "dark" ? "☾" : "◐";
  const name = theme === "system" ? text("system", "跟随系统") : theme === "light" ? text("light", "浅色") : text("dark", "深色");
  const label = text("Theme", "主题") + ": " + name;
  return <button type="button" className="icon-button" onClick={() => setTheme(next[theme])} aria-label={label} title={label}>{icon}</button>;
}
