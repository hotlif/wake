import "./api.css";
import { bind, useCell, useId } from "@crab-dev/aot-dom";
import type * as UI from "@crab-dev/wake/docs";
import { apiDocs } from "@@wake/docs/api-data.ts";
import { apiHost } from "@@wake/docs/runtime/app.tsx";

const { Slot, text } = apiHost;

export function API({ source, symbol, __wakePage }: { source: string; symbol: string; component?: string; __wakePage: string }) {
  const key = __wakePage + "|" + source + "|" + symbol;
  const doc = (apiDocs as Record<string, any>)[key];
  const [filter, setFilter] = useCell("");

  const props = () => (doc?.props || []).filter((prop: any) => (prop.name + " " + prop.description + " " + prop.type_text).toLowerCase().includes(filter().toLowerCase()));
  return <Slot name="ApiTable" fallback={DefaultApiTable} symbol={symbol} description={doc?.description || ''}
    live={{ properties: props, filter }} total={doc?.props.length || 0} setFilter={setFilter}
    inherited={doc?.inherited || []} warnings={doc?.warnings || []}
    error={doc ? null : text('API data not found', '找不到 API 数据') + ': ' + symbol} />;
}

function DefaultApiTable(state: UI.ApiTableProps) {
  const { symbol, description, total, setFilter, error, inherited, warnings } = state;
  const statusId = 'api-status-' + useId().replace(/:/g, '');
  const doc = { description, props: { length: total }, inherited, warnings };
  if (error) return <div className="callout error" role="alert">{error}</div>;
  return <section className="api-section" aria-labelledby={"api-" + symbol}>
    <div className="api-heading">
      <div><span className="eyebrow">{text("Props", "属性")}</span><h2 id={"api-" + symbol}>{symbol}</h2></div>
      <div className="api-filter"><span className="search-icon" aria-hidden="true" /><input aria-label={text("Filter properties", "筛选属性")} aria-describedby={statusId} placeholder={text("Filter by name or type…", "按名称或类型筛选…")} value={bind(() => state.filter)} onInput={(event) => setFilter(event.currentTarget.value)} /></div>
    </div>
    {doc.description && <p>{doc.description}</p>}
    <p className="api-filter-status" id={statusId} role="status" aria-live="polite">{() => state.filter ? text(state.properties.length + " of " + doc.props.length + " properties", "找到 " + state.properties.length + " / " + doc.props.length + " 个属性") : text(doc.props.length + " properties", "共 " + doc.props.length + " 个属性")}</p>
    {bind(() => state.properties.length > 0 ? <div className="api-table-wrap"><table className="api-table"><caption className="sr-only">{symbol} {text("properties", "属性")}</caption><thead><tr><th>{text("Property", "属性")}</th><th>{text("Type", "类型")}</th><th>{text("Default", "默认值")}</th><th>{text("Description", "说明")}</th></tr></thead><tbody>
      {state.properties.map((prop: any) => <tr key={prop.name} className={prop.deprecated ? "deprecated" : ""}>
        <td data-label={text("Property", "属性")}><code>{prop.name}</code>{prop.required && <span className="required">{text("required", "必填")}</span>}{prop.deprecated && <span className="deprecated-badge">{text("deprecated", "已废弃")}</span>}</td>
        <td data-label={text("Type", "类型")}><code className="type-code">{prop.type_text}</code></td>
        <td data-label={text("Default", "默认值")}><code>{prop.default_value || "—"}</code></td>
        <td data-label={text("Description", "说明")}>{prop.description || "—"}{prop.since && <small>{text("Since", "始于")} {prop.since}</small>}</td>
      </tr>)}
    </tbody></table></div> : <div className="api-empty"><strong>{text("No matching properties", "没有匹配的属性")}</strong><span>{text("Try another name or type keyword.", "请尝试其他属性名或类型关键词。")}</span><button type="button" onClick={() => setFilter("")}>{text("Clear filter", "清除筛选")}</button></div>, () => [state.filter])}
    {doc.inherited.map((group: any) => <details className="inherited" key={group.name + group.source}><summary>{text("Inherited from", "继承自")} <code>{group.name}</code></summary><p>{group.type_text} · {group.source}</p></details>)}
    {doc.warnings.map((warning: string) => <div className="callout warning" key={warning}>{warning}</div>)}
  </section>;
}
