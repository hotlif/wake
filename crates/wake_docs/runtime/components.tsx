import { bind, useCell, useEffect, useRef, type Key, type DOMChild, type Setter } from "@crab-dev/aot-dom";
import {
  Alert,
  Button,
  Check,
  Code2,
  Copy,
  Dialog,
  Drawer,
  Empty,
  LineEdit,
  LoadStateType,
  Menu,
  Monitor,
  Moon,
  NodeType,
  NumberEdit,
  RotateCcw,
  Segmented,
  Select,
  SlidersHorizontal,
  Sun,
  Switch,
  Tag,
  TextEdit,
  Tooltip,
  Tree,
  type TreeNode,
} from "@crab-dev/wake/internal/components-runtime";
import { demos } from "@@wake/docs/registry.ts";
import { siteConfig } from "@@wake/docs/config.tsx";
import { applyLocationArgs, equalValue, locationHash, readLocationHash } from "./components-state.mjs";

type DemoRecord = (typeof demos)[number];
type Viewport = "responsive" | "tablet" | "mobile";
type Theme = "light" | "dark" | "system";
type Args = Record<string, unknown>;
type WorkbenchTreeNode = TreeNode & { demoId?: string; searchText: string };
type LocationState = { id?: string; args: Args; unset: string[]; viewport: Viewport };

const isChinese = siteConfig.locale.toLowerCase().startsWith("zh");
const text = (english: string, chinese: string) => isChinese ? chinese : english;
const unsetSelectValue = "__wake_unset__";

function treeNodeKey(kind: "group" | "component" | "demo", ...parts: string[]): string {
  return kind + ":" + parts.map(encodeURIComponent).join("/");
}

function demoTreeKey(id: string): string {
  return treeNodeKey("demo", id);
}

function buildTreeData(records: readonly DemoRecord[]): WorkbenchTreeNode[] {
  const catalog = new Map<string, Map<string, DemoRecord[]>>();
  records.forEach((demo) => {
    if (!catalog.has(demo.group)) catalog.set(demo.group, new Map());
    const components = catalog.get(demo.group)!;
    if (!components.has(demo.component)) components.set(demo.component, []);
    components.get(demo.component)!.push(demo);
  });

  const nodes: WorkbenchTreeNode[] = [];
  Array.from(catalog).forEach(([group, components], groupIndex) => {
    const groupNode: WorkbenchTreeNode = {
      id: treeNodeKey("group", group),
      type: NodeType.FOLDER,
      title: group,
      parent: null,
      loadState: LoadStateType.LOADING_COMPLETED,
      priority: groupIndex,
      searchText: group.toLowerCase(),
    };
    nodes.push(groupNode);

    Array.from(components).forEach(([component, items], componentIndex) => {
      const componentNode: WorkbenchTreeNode = {
        id: treeNodeKey("component", group, component),
        type: NodeType.FOLDER,
        title: component,
        parent: groupNode,
        loadState: LoadStateType.LOADING_COMPLETED,
        priority: componentIndex,
        searchText: (group + " " + component).toLowerCase(),
      };
      nodes.push(componentNode);

      items.forEach((demo, demoIndex) => {
        nodes.push({
          id: demoTreeKey(demo.id),
          type: NodeType.FILE,
          title: demo.title,
          parent: componentNode,
          loadState: LoadStateType.LOADING_COMPLETED,
          priority: demoIndex,
          demoId: demo.id,
          searchText: (demo.group + " " + demo.component + " " + demo.title).toLowerCase(),
        });
      });
    });
  });
  return nodes;
}

function useMediaQuery(query: string): () => boolean {
  const [matches, setMatches] = useCell(() => window.matchMedia(query).matches);
  useEffect(() => {
    const media = window.matchMedia(query);
    const update = () => setMatches(media.matches);
    update();
    media.addEventListener("change", update);
    return () => media.removeEventListener("change", update);
  });
  return matches;
}

function encodeSelectValue(value: unknown): string {
  return JSON.stringify(value) ?? "undefined";
}

function themeLabel(theme: Theme): string {
  if (theme === "light") return text("Light", "浅色");
  if (theme === "dark") return text("Dark", "深色");
  return text("System", "跟随系统");
}

function isPlainObject(value: unknown): value is Args {
  return Boolean(value) && typeof value === "object" && !Array.isArray(value);
}

function serializableArgs(value: unknown): { args: Args; warning?: string } {
  if (!isPlainObject(value)) return { args: {} };
  try {
    const encoded = JSON.stringify(value, (_key, next) => {
      if (["function", "symbol", "bigint", "undefined"].includes(typeof next)) {
        throw new TypeError("meta.args contains a non-JSON value");
      }
      return next;
    });
    return { args: JSON.parse(encoded) as Args };
  } catch {
    return {
      args: {},
      warning: text("meta.args must contain JSON-serializable values.", "meta.args 只能包含可 JSON 序列化的值。"),
    };
  }
}

function controlDefaults(demo: DemoRecord): Args {
  return Object.fromEntries(
    demo.controls
      .filter((control) => control.defaultValue !== undefined)
      .map((control) => [control.name, control.defaultValue]),
  );
}

function copyText(value: string): Promise<void> {
  if (navigator.clipboard?.writeText) return navigator.clipboard.writeText(value);
  const textarea = document.createElement("textarea");
  textarea.value = value;
  textarea.setAttribute("readonly", "");
  textarea.style.position = "fixed";
  textarea.style.opacity = "0";
  document.body.appendChild(textarea);
  textarea.select();
  try {
    return document.execCommand("copy")
      ? Promise.resolve()
      : Promise.reject(new Error("copy unavailable"));
  } catch (reason) {
    return Promise.reject(reason);
  } finally {
    textarea.remove();
  }
}

function readLocation(): LocationState {
  return readLocationHash(window.location.hash) as LocationState;
}

function useTheme() {
  const [theme, setTheme] = useCell<Theme>(() => {
    try {
      const saved = localStorage.getItem("wake-docs-theme");
      if (saved === "light" || saved === "dark" || saved === "system") return saved;
    } catch { /* Third-party iframe storage may be disabled. */ }
    return siteConfig.defaultTheme as Theme;
  });
  const resolve = (value: Theme) => value === "system"
    ? (window.matchMedia("(prefers-color-scheme: dark)").matches ? "dark" : "light")
    : value;
  const [resolved, setResolved] = useCell<"light" | "dark">(() => resolve(theme()));
  useEffect(() => {
    const media = window.matchMedia("(prefers-color-scheme: dark)");
    const update = () => setResolved(resolve(theme()));
    update();
    media.addEventListener("change", update);
    return () => media.removeEventListener("change", update);
  });
  useEffect(() => {
    try { localStorage.setItem("wake-docs-theme", theme()); } catch { /* Session only. */ }
    document.documentElement.lang = siteConfig.locale;
    document.documentElement.dataset.theme = resolved();
    if (siteConfig.accentColor) {
      document.documentElement.style.setProperty("--wake-accent", siteConfig.accentColor);
    }
  });
  return { theme, resolved, setTheme };
}

function JsonControl({
  label,
  value,
  setValue,
}: {
  label: string;
  value: () => unknown;
  setValue: (value: unknown) => void;
}) {
  const [draft, setDraft] = useCell(() => JSON.stringify(value() ?? null, null, 2));
  const [error, setError] = useCell("");
  useEffect(() => {
    setDraft(JSON.stringify(value() ?? null, null, 2));
    setError("");
  });
  const commit = () => {
    try {
      setValue(JSON.parse(draft()));
      setError("");
    } catch (reason) {
      setError(text("Invalid JSON: ", "JSON 格式无效：") + String(reason));
    }
  };
  return <>
    <TextEdit
      className="workbench-control-field workbench-control-field-json"
      aria-label={label}
      value={bind(draft)}
      rows={5}
      status={bind(() => error() ? "error" : undefined)}
      onChange={(event) => setDraft(event.currentTarget.value)}
      onBlur={commit}
    />
    {() => error() && <Alert className="workbench-diagnostics-alert workbench-control-error" type="error" showIcon>{error()}</Alert>}
  </>;
}

function Control({
  control,
  value,
  defaultValue,
  setValue,
  clear,
}: {
  control: DemoRecord["controls"][number];
  value: () => unknown;
  defaultValue: unknown;
  setValue: (value: unknown) => void;
  clear: () => void;
}) {
  const rowRef = useRef<HTMLDivElement>(null);
  const typeLabel = control.kind === "select"
    ? text(`enum · ${control.options.length}`, `枚举 · ${control.options.length}`)
    : control.kind === "json" ? "JSON" : control.kind;
  const clearValue = () => {
    clear();
    requestAnimationFrame(() => {
      rowRef.current?.querySelector<HTMLElement>(
        'button.workbench-control-field, input.workbench-control-field, textarea.workbench-control-field, .workbench-control-field button, .workbench-control-field input, .workbench-control-field textarea, .workbench-control-field [tabindex]:not([tabindex="-1"])',
      )?.focus();
    });
  };
  let input: DOMChild;
  if (control.kind === "boolean") {
    input = <Switch
      className="workbench-control-field"
      aria-label={control.name}
      checked={bind(() => Boolean(value()))}
      onChange={(checked) => setValue(checked)}
    />;
  } else if (control.kind === "string") {
    input = <LineEdit
      className="workbench-control-field"
      aria-label={control.name}
      value={bind(() => typeof value() === "string" ? value() : "")}
      onChange={(event) => setValue(event.currentTarget.value)}
    />;
  } else if (control.kind === "number") {
    input = <div className="workbench-control-field workbench-number-field">
      <NumberEdit
        aria-label={control.name}
        value={bind(() => typeof value() === "number" ? value() : null)}
        onChange={(next) => setValue(next === null ? undefined : next)}
      />
    </div>;
  } else if (control.kind === "select") {
    const options = [
      ...(!control.required ? [{ label: text("Unset", "未设置"), value: unsetSelectValue }] : []),
      ...control.options.map((option) => ({
        label: typeof option === "string" ? option : encodeSelectValue(option),
        value: encodeSelectValue(option),
      })),
    ];
    input = <Select
      className="workbench-control-field"
      aria-label={control.name}
      value={bind(() => value() === undefined ? unsetSelectValue : encodeSelectValue(value()))}
      options={options}
      placeholder={text("Select a value", "请选择")}
      onChange={(encoded) => setValue(encoded === undefined || encoded === unsetSelectValue ? undefined : JSON.parse(encoded))}
    />;
  } else if (control.kind === "json") {
    input = <JsonControl label={control.name} value={value} setValue={setValue} />;
  } else {
    input = <div className="workbench-readonly">{control.typeText}</div>;
  }
  return <div ref={rowRef} className={"workbench-control" + (control.deprecated ? " is-deprecated" : "")}>
    <div className="workbench-control-heading">
      <div className="workbench-control-identity">
        <strong>{control.name}{control.required && <i>*</i>}</strong>
        <Tooltip className="workbench-type-tooltip" title={control.typeText}>
          <Tag
            className="workbench-type-tag"
            size="small"
            tabIndex={0}
            aria-label={text(
              `View the full type for ${control.name}: `,
              `查看 ${control.name} 的完整类型：`,
            ) + control.typeText}
          >{typeLabel}</Tag>
        </Tooltip>
      </div>
      {bind(() => !control.required && control.kind !== "readonly" && value() !== undefined && <Button
        className={"workbench-control-action" + (!equalValue(value(), defaultValue) ? " is-visible" : "")}
        appearance="text"
        size="small"
        type="button"
        aria-label={text(
          `Unset ${control.name} and leave it unspecified`,
          `清除 ${control.name}，将其设为未设置`,
        )}
        onClick={clearValue}
      >{text("Unset", "清除")}</Button>, () => [value()])}
    </div>
    {input}
    {control.description && <p>{control.description}</p>}
    {control.deprecated && <p className="workbench-deprecated">{text("Deprecated", "已废弃")}: {control.deprecated}</p>}
  </div>;
}

function searchCatalog(treeData: TreeNode[], query: () => string) {
  const needle = query().trim().toLowerCase();
  if (!needle) return { match: undefined, expanded: [], any: true };
  const match = (node: TreeNode) => (node as WorkbenchTreeNode).searchText.includes(needle);
  const found = treeData.filter(match);
  const parents = new Set<Key>();
  for (const item of found) {
    for (let parent = item.parent; parent; parent = parent.parent) parents.add(parent.id);
  }
  return { match, expanded: Array.from(parents), any: found.length > 0 };
}

function DemoCatalog({ mobile, query, setQuery, treeData, expandedKeys, setExpandedKeys, selectedId, onChoose }: {
  mobile?: boolean;
  query: () => string;
  setQuery: (value: string) => void;
  treeData: TreeNode[];
  expandedKeys: () => Key[];
  setExpandedKeys: Setter<Key[]>;
  selectedId: () => string;
  onChoose: (demo: DemoRecord) => void;
}) {
  const search = searchCatalog(treeData, query);
  return <div className={mobile ? "workbench-mobile-catalog" : "workbench-desktop-catalog"}>
    <LineEdit className="workbench-search" aria-label={text("Search components", "搜索组件")}
      value={bind(query)} allowClear onClear={() => setQuery("")}
      onChange={event => setQuery(event.currentTarget.value)} placeholder={text("Search components…", "搜索组件…")} />
    <nav aria-label={text("Component demos", "组件示例")}>
      <div hidden={bind(() => !search.any)} className={mobile ? "workbench-mobile-tree-viewport" : "workbench-tree-viewport"}>
        <Tree className="workbench-tree" treeData={treeData}
          expandedKeys={bind(() => search.match ? search.expanded : expandedKeys())}
          selectKeys={bind(() => [demoTreeKey(selectedId())], () => [selectedId()])}
          filterTreeNode={bind(() => search.match)}
          onExpanded={({ node }) => {
            if (search.match) return;
            setExpandedKeys(current => current.includes(node.id)
              ? current.filter(key => key !== node.id) : [...current, node.id]);
          }}
          onSelect={({ node }) => {
            const demo = demos.find(item => item.id === (node as WorkbenchTreeNode).demoId);
            if (demo) onChoose(demo);
          }} />
      </div>
      {bind(() => !search.any && <Empty className="workbench-empty-state"
        title={text("No matching components", "没有匹配的组件")}
        description={text("Try another search term.", "请尝试其他搜索关键词。")} />, () => [search.any])}
    </nav>
  </div>;
}

function ControlsContent({
  selected,
  args,
  defaults,
  updateArg,
  showHeading = true,
}: {
  selected?: DemoRecord;
  args: () => Args;
  defaults: Args;
  updateArg: (name: string, value: unknown) => void;
  showHeading?: boolean;
}) {
  const controlCount = selected?.controls.filter((control) => control.kind !== "readonly").length || 0;
  return <>
    {showHeading && <div className="workbench-controls-heading"><strong>{text("Controls", "属性控件")}</strong><Tag className="workbench-count-tag" size="small">{controlCount}</Tag></div>}
    {selected?.controls.map((control) => <Control
      key={control.name}
      control={control}
      value={() => args()[control.name]}
      defaultValue={defaults[control.name]}
      setValue={(value) => updateArg(control.name, value)}
      clear={() => updateArg(control.name, undefined)}
    />)}
    {!selected?.controls.length && <Empty
      className="workbench-empty-state workbench-no-controls"
      imageSize={48}
      title={text("No controls", "暂无属性控件")}
      description={text("Type the default demo parameter to generate controls.", "为默认导出的示例参数标注类型，即可生成控件。")}
    />}
  </>;
}

export function ComponentsApp() {
  const location = readLocation();
  const initial = demos.find((demo) => demo.id === location.id) || demos[0];
  const [selectedId, setSelectedId] = useCell(initial?.id || "");
  const [query, setQuery] = useCell("");
  const [args, setArgs] = useCell<Args>({});
  const [defaults, setDefaults] = useCell<Args>({});
  const [loadedId, setLoadedId] = useCell("");
  const [viewport, setViewport] = useCell<Viewport>(location.viewport);
  const [source, setSource] = useCell("");
  const [sourceOpen, setSourceOpen] = useCell(false);
  const [navigationOpen, setNavigationOpen] = useCell(false);
  const [controlsOpen, setControlsOpen] = useCell(false);
  const [runtimeWarnings, setRuntimeWarnings] = useCell<string[]>([]);
  const [error, setError] = useCell("");
  const [copied, setCopied] = useCell(false);
  const [sourceCopied, setSourceCopied] = useCell(false);
  const frameRef = useRef<HTMLIFrameElement>(null);
  const isMobile = useMediaQuery("(max-width: 760px)");
  const { theme, resolved, setTheme } = useTheme();
  const readSelected = () => demos.find(demo => demo.id === selectedId()) || demos[0];
  const treeData = buildTreeData(demos);
  const [expandedKeys, setExpandedKeys] = useCell<Key[]>(
    () => treeData.filter(node => node.type === NodeType.FOLDER).map(node => node.id),
  );
  const controlCount = () => readSelected()?.controls.filter(control => control.kind !== "readonly").length || 0;

  useEffect(() => {
    if (isMobile()) return;
    setNavigationOpen(false);
    setControlsOpen(false);
  });

  useEffect(() => {
    const syncLocation = () => {
      const next = readLocation();
      if (next.id && demos.some((demo) => demo.id === next.id)) {
        if (next.id === selectedId() && loadedId() === next.id) {
          setArgs(applyLocationArgs(defaults(), next));
        } else {
          setSourceOpen(false);
        }
        setSelectedId(next.id);
        setViewport(next.viewport);
      }
    };
    window.addEventListener("hashchange", syncLocation);
    window.addEventListener("popstate", syncLocation);
    return () => {
      window.removeEventListener("hashchange", syncLocation);
      window.removeEventListener("popstate", syncLocation);
    };
  }, []);
  useEffect(() => {
    const selected = readSelected();
    if (!selected) return;
    setLoadedId("");
    setError("");
    setSource("");
    let active = true;
    Promise.all([selected.load(), selected.loadSource()]).then(([module, sourceModule]) => {
      if (!active) return;
      const metaArgs = serializableArgs(module.meta?.args);
      const nextDefaults = { ...controlDefaults(selected), ...metaArgs.args };
      const currentLocation = readLocation();
      const nextArgs = currentLocation.id === selected.id
        ? applyLocationArgs(nextDefaults, currentLocation)
        : nextDefaults;
      setDefaults(nextDefaults);
      setArgs(nextArgs);
      setViewport(currentLocation.id === selected.id ? currentLocation.viewport : "responsive");
      setSource(sourceModule.default || "");
      setRuntimeWarnings(metaArgs.warning ? [metaArgs.warning] : []);
      setLoadedId(selected.id);
    }).catch((reason) => {
      if (active) setError(String(reason?.stack || reason));
    });
    return () => { active = false; };
  });

  useEffect(() => {
    const selected = readSelected();
    if (!selected || loadedId() !== selected.id) return;
    frameRef.current?.contentWindow?.postMessage({ type: "wake:args", id: selected.id, args: args() }, "*");
    const next = locationHash(selected.id, args(), defaults(), viewport());
    if (window.location.hash !== next) history.replaceState(null, "", next);
  });

  useEffect(() => {
    const receive = (event: MessageEvent) => {
      if (event.source !== frameRef.current?.contentWindow || !event.data) return;
      if (event.data.type === "wake:ready") {
        setError("");
        frameRef.current?.contentWindow?.postMessage({ type: "wake:theme", theme: resolved() }, "*");
        frameRef.current?.contentWindow?.postMessage({ type: "wake:args", id: selectedId(), args: args() }, "*");
      }
      if (event.data.type === "wake:error") setError(String(event.data.error || text("Demo failed", "示例运行失败")));
    };
    window.addEventListener("message", receive);
    return () => window.removeEventListener("message", receive);
  }, []);

  useEffect(() => {
    frameRef.current?.contentWindow?.postMessage({ type: "wake:theme", theme: resolved() }, "*");
  });

  const choose = (demo: DemoRecord) => {
    setNavigationOpen(false);
    if (demo.id === selectedId()) return;
    setSelectedId(demo.id);
    setArgs({});
    setDefaults({});
    setViewport("responsive");
    setSourceOpen(false);
    history.pushState(null, "", locationHash(demo.id, {}, {}, "responsive"));
  };
  const updateArg = (name: string, value: unknown) => {
    setError("");
    setArgs((current) => {
      const next = { ...current };
      if (value === undefined) delete next[name];
      else next[name] = value;
      return next;
    });
  };
  const copyLink = () => copyText(window.location.href).then(() => {
    setCopied(true);
    window.setTimeout(() => setCopied(false), 1400);
  }).catch((reason) => setError(text("Copy failed", "复制失败") + ": " + String(reason)));
  const copySource = () => copyText(source()).then(() => {
    setSourceCopied(true);
    window.setTimeout(() => setSourceCopied(false), 1400);
    return false;
  }).catch((reason) => {
    setError(text("Copy source failed", "复制源码失败") + ": " + String(reason));
    return false;
  });
  if (!demos.length) return <main className="workbench-empty">
    <Empty className="workbench-empty-state" title={text("No component demos found", "没有找到组件示例")}
      description={text("Add a *.demo.tsx file under the configured docs source directory.", "请在配置的文档目录中添加 *.demo.tsx 文件。")} />
  </main>;

  const frame = bind(() => {
    const selected = readSelected();
    return <iframe ref={frameRef} title={selected.title}
      src={siteConfig.basePath + "?__wake_demo=" + encodeURIComponent(selected.id)}
      sandbox="allow-scripts allow-same-origin" />;
  }, () => [selectedId()]);
  const diagnostics = bind(() => {
    const selected = readSelected();
    const warnings = [...selected.warnings, ...runtimeWarnings()];
    return (error() || warnings.length > 0) && <div className="workbench-diagnostics" role="status">
      {error() && <Alert className="workbench-diagnostics-alert" type="error" title={text("Runtime error", "运行错误")}>{error()}</Alert>}
      {warnings.map((warning, i) => <Alert className="workbench-diagnostics-alert" type="warning"
        title={text("Warning", "警告")} key={i}>{warning}</Alert>)}
    </div>;
  }, () => [selectedId(), error(), runtimeWarnings()]);

  if (siteConfig.presentation === "embedded") return <main className="workbench-embedded">
    <div className="workbench-embedded-preview">{frame}</div>
    {diagnostics}
  </main>;

  const catalog = { query, setQuery, treeData, expandedKeys, setExpandedKeys, selectedId, onChoose: choose };
  const controls = (mobile = false) => bind(() => <ControlsContent selected={readSelected()} args={args}
    defaults={defaults()} updateArg={updateArg} showHeading={!mobile} />, () => [selectedId(), defaults()]);
  const toolbar = bind(() => {
    const selected = readSelected();
    const nextTheme: Theme = theme() === "system" ? "light" : theme() === "light" ? "dark" : "system";
    const cycleTheme = () => setTheme(nextTheme);
    const resetTooltip = text("Reset controls", "重置属性");
    const resetActionLabel = text("Restore all controls to their defaults", "将所有属性恢复为默认值");
    const themeTooltip = theme() === "system"
      ? text(`System theme (currently ${themeLabel(resolved())})`, `跟随系统（当前显示：${themeLabel(resolved())}）`)
      : text(`Theme: ${themeLabel(theme())}`, `主题：${themeLabel(theme())}`);
    const themeActionLabel = theme() === "system"
      ? text(
        `Theme follows the system (currently ${themeLabel(resolved())}); switch to Light`,
        `当前设置：跟随系统（当前显示：${themeLabel(resolved())}）；切换到浅色`,
      )
      : text(
        `Current theme: ${themeLabel(theme())}; switch to ${themeLabel(nextTheme)}`,
        `当前主题：${themeLabel(theme())}；切换到${themeLabel(nextTheme)}`,
      );
    const copyTooltip = copied() ? text("Link copied", "链接已复制") : text("Copy link", "复制链接");
    const copyActionLabel = copied()
      ? text("Link copied", "链接已复制")
      : text("Copy the current page link", "复制当前页面链接");
    const ThemeIcon = theme() === "light" ? Sun : theme() === "dark" ? Moon : Monitor;
    const sourceActionLabel = text("View source code", "查看源码");
    return <header className="workbench-toolbar">
        <div className="workbench-toolbar-heading">
          <Button
            className="workbench-mobile-trigger workbench-mobile-navigation-trigger"
            appearance="text"
            size="middle"
            shape="circle"
            type="button"
            icon={<Menu size={18} aria-hidden="true" />}
            aria-label={text("Open component list", "打开组件列表")}
            aria-haspopup="dialog"
            aria-controls="workbench-navigation-drawer"
            aria-expanded={bind(navigationOpen)}
            onClick={() => setNavigationOpen(true)}
          />
          <div className="workbench-toolbar-title"><strong>{selected?.component}</strong><span>/ {selected?.title}</span></div>
          <Button
            className="workbench-mobile-trigger workbench-mobile-controls-trigger"
            appearance="text"
            size="middle"
            shape="circle"
            type="button"
            icon={<SlidersHorizontal size={18} aria-hidden="true" />}
            aria-label={text(`Open ${controlCount()} controls`, `打开 ${controlCount()} 个属性控件`)}
            aria-haspopup="dialog"
            aria-controls="workbench-controls-drawer"
            aria-expanded={bind(controlsOpen)}
            onClick={() => setControlsOpen(true)}
          />
        </div>
        <div className="workbench-toolbar-actions">
          <Segmented
            className="workbench-viewport-selector"
            aria-label={text("Preview viewport", "预览视口")}
            value={bind(viewport)}
            options={[
              { value: "responsive", label: text("Wide", "宽屏") },
              { value: "tablet", label: text("Tablet", "平板") },
              { value: "mobile", label: text("Mobile", "手机") },
            ]}
            onChange={(next) => setViewport(next as Viewport)}
          />
          <div className="workbench-action-group" role="group" aria-label={text("Workbench actions", "工作台操作")}>
            <Tooltip title={sourceActionLabel} placement="bottom">
              <Button
                className="workbench-action-button workbench-action-source"
                appearance="text"
                size="middle"
                shape="circle"
                type="button"
                icon={<Code2 size={16} aria-hidden="true" />}
                aria-label={sourceActionLabel}
                aria-haspopup="dialog"
                aria-expanded={bind(sourceOpen)}
                onClick={() => setSourceOpen(true)}
              />
            </Tooltip>
            <Tooltip title={resetTooltip} placement="bottom">
              <Button
                className="workbench-action-button workbench-action-reset"
                appearance="text"
                size="middle"
                shape="circle"
                type="button"
                icon={<RotateCcw size={16} aria-hidden="true" />}
                aria-label={resetActionLabel}
                onClick={() => {
                  setError("");
                  setArgs(defaults());
                }}
              />
            </Tooltip>
            <Tooltip title={themeTooltip} placement="bottom">
              <Button
                className="workbench-action-button workbench-action-theme"
                appearance="text"
                size="middle"
                shape="circle"
                type="button"
                icon={<ThemeIcon size={16} aria-hidden="true" />}
                aria-label={themeActionLabel}
                onClick={cycleTheme}
              />
            </Tooltip>
            <Tooltip title={copyTooltip} placement="bottom">
              <Button
                className="workbench-action-button workbench-action-copy"
                appearance="text"
                size="middle"
                shape="circle"
                type="button"
                icon={copied()
                  ? <Check size={16} aria-hidden="true" />
                  : <Copy size={16} aria-hidden="true" />}
                aria-label={copyActionLabel}
                onClick={copyLink}
              />
            </Tooltip>
            <span className="sr-only" role="status" aria-live="polite">{copied() ? copyActionLabel : ""}</span>
          </div>
        </div>
      </header>;
  }, () => [selectedId(), theme(), resolved(), copied()]);

  return <div className="workbench-shell">
    <aside className="workbench-sidebar">
      <div className="workbench-brand"><strong>{siteConfig.title}</strong><span>{text("Components", "组件")}</span></div>
      <DemoCatalog {...catalog} />
    </aside>
    <main className="workbench-main">
      {toolbar}
      <div className="workbench-canvas">
        <div className={bind(() => "workbench-viewport workbench-viewport-" + viewport())}
          style={bind(() => ({ width: viewport() === "mobile" ? "390px" : viewport() === "tablet" ? "768px" : "100%" }))}>
          {frame}
        </div>
      </div>
      {diagnostics}
      <Dialog className="workbench-source-dialog" open={bind(sourceOpen)}
        onOpenChange={(open) => { setSourceOpen(open); if (!open) setSourceCopied(false); }}
        title={bind(() => text("Source code", "源码") + " · " + readSelected().title)} maskClosable
        i18n={bind(() => ({ cancelText: text("Close", "关闭"),
          confirmText: sourceCopied() ? text("Copied", "已复制") : text("Copy source", "复制源码") }))}
        onConfirm={copySource}>
        <div className="workbench-source-dialog-body">
          <div className="workbench-source-path"><Code2 size={14} /><code>{selectedId}</code></div>
          {bind(() => source() ? <pre tabIndex={0}><code>{source()}</code></pre>
            : <Empty className="workbench-empty-state" title={text("Loading source code", "正在加载源码")} />,
            () => [source()])}
          <span className="sr-only" role="status" aria-live="polite">{() => sourceCopied() ? text("Source copied", "源码已复制") : ""}</span>
        </div>
      </Dialog>
    </main>
    <aside className="workbench-controls">{controls()}</aside>
    {bind(() => isMobile() && <>
      <Drawer id="workbench-navigation-drawer" className="workbench-mobile-drawer workbench-mobile-navigation-drawer"
        open={bind(navigationOpen)} onOpenChange={setNavigationOpen} placement="left"
        title={text("Components", "组件列表")} closeLabel={text("Close component list", "关闭组件列表")}>
        <DemoCatalog {...catalog} mobile />
      </Drawer>
      <Drawer id="workbench-controls-drawer" className="workbench-mobile-drawer workbench-mobile-controls-drawer"
        open={bind(controlsOpen)} onOpenChange={setControlsOpen} placement="right"
        title={<span className="workbench-mobile-drawer-title">{text("Controls", "属性控件")}<Tag className="workbench-count-tag">{controlCount}</Tag></span>}
        closeLabel={text("Close controls", "关闭属性控件")}>
        {controls(true)}
      </Drawer>
    </>, () => [isMobile()])}
  </div>;
}
