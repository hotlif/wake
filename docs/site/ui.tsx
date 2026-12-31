import { bind } from "@crab-dev/aot-dom";
import { defineDocsUI, type PageProps } from "@crab-dev/wake/docs";
import { DefaultPage } from "@@wake/docs/runtime/defaults.tsx";
import { Header } from "./Header";
import { Navigation } from "./Navigation";
import { ScopedSearch } from "./ScopedSearch";
import { directoryFor } from "./spaces";

function Page(props: PageProps) {
  const { page, previous, next, theme } = props;
  const directory = directoryFor(page.slug);
  return <span data-wake-default="Page" data-theme={bind(() => theme.resolved)} style={{display: "contents"}}>
    <DefaultPage {...props}
      previous={previous && directoryFor(previous.slug) === directory ? previous : null}
      next={next && directoryFor(next.slug) === directory ? next : null} />
  </span>;
}

export default defineDocsUI({ Header, Navigation, Page, SearchDialog: ScopedSearch });
