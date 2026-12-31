import { bind, useCell, useEffect } from "@crab-dev/aot-dom";
import type { SearchDialogProps, SearchResult, SearchState } from "@crab-dev/wake/docs";
import { spaceFor } from "./spaces";

// Use the same lazy modules as Wake Docs. Limit the corpus before ranking, so
// the global result limit never hides a match from the active product.
async function loadSearch() {
  const [dialog, engine, registry] = await Promise.all([
    import("@@wake/docs/runtime/search-dialog.tsx"),
    import("@@wake/docs/runtime/search.mjs"),
    import("@@wake/docs/registry.ts"),
  ]);
  return { Dialog: dialog.default, engine, pages: registry.pages };
}

export function ScopedSearch(props: SearchDialogProps) {
  if (!props.search.open) return null;
  const { route, search, theme } = props;
  const currentSpace = () => spaceFor(route.page?.slug ?? "/");
  const [modules, ready] = useCell<Awaited<ReturnType<typeof loadSearch>> | null>(null);
  const [corpus, loaded] = useCell<typeof import("@@wake/docs/search-corpus.ts") | undefined>(undefined);
  const [error, fail] = useCell<string | null>(null);
  useEffect(() => {
    let closed = false;
    const failed = () => { if (!closed) fail("搜索索引加载失败，请关闭后重试"); };
    loadSearch().then(value => { if (!closed) ready(value); }, failed);
    import("@@wake/docs/search-corpus.ts").then(value => { if (!closed) loaded(value); }, failed);
    return () => { closed = true; };
  }, []);

  return <span data-wake-default="SearchDialog" data-theme={bind(() => theme.resolved)} style={{display: "contents"}}>
    {bind(() => {
      const bundle = modules();
      if (!bundle) return <button type="button" className="search-backdrop" onClick={() => search.setOpen(false)}>
        {bind(() => error() ?? "正在载入搜索…")}
      </button>;
      const { Dialog, engine, pages } = bundle;
      const labels = { section: "章节", prop: "属性" };
      // Back/forward navigation can change the product without closing the dialog.
      let space = currentSpace();
      let indexed = corpus();
      const createMatcher = () => engine.createMatcher(
        pages.filter(page => spaceFor(page.slug) === space), labels, route.href, indexed,
      );
      let matcher = createMatcher();
      let previousQuery: string | undefined;
      let results: SearchResult[] = [];
      const scoped: SearchState = {
        get open() { return search.open; },
        get query() { return search.query; },
        get activeIndex() { return search.activeIndex; },
        get results() {
          const nextSpace = currentSpace();
          if (space !== nextSpace || indexed !== corpus()) {
            space = nextSpace;
            indexed = corpus();
            matcher = createMatcher();
            previousQuery = undefined;
          }
          if (previousQuery !== search.query) {
            previousQuery = search.query;
            results = matcher.find(search.query);
          }
          return results;
        },
        get loading() { return !error() && !corpus(); },
        get error() { return error(); },
        shortcut: search.shortcut,
        setOpen: search.setOpen, setQuery: search.setQuery, setActiveIndex: search.setActiveIndex, select: search.select,
      };
      return <Dialog {...props} search={scoped} />;
    }, () => [modules()])}
  </span>;
}
