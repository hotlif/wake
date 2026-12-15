import assert from "node:assert/strict";
import test from "node:test";

import { createMatcher, createSearchIndex, searchDocs } from "./search.mjs";
import {
  canonicalRoutePath,
  docsRouteHref,
  findPageForPath,
  routePathFromDecoded,
  routePathFromLocation,
} from "./routes.mjs";

function page(overrides = {}) {
  return {
    id: "index",
    file: "docs/index.mdx",
    title: "Wake",
    description: "Rust-native tooling",
    slug: "/",
    group: "Start",
    section: "",
    hidden: false,
    headings: [],
    searchText: "",
    ...overrides,
  };
}

test("the first search can select titles before full text and API props arrive", () => {
  const pages = [{ title: "Install", slug: "/setup", load() { assert.fail("loaded a page"); } }];
  const href = slug => "/docs" + slug;
  const titles = createMatcher(pages, {}, href);
  assert.equal(titles.complete, false);
  assert.equal(titles.find("install")[0].href, "/docs/setup");
  assert.deepEqual(titles.find("download"), []);
  const full = createMatcher(pages, {}, href, {
    searchBySlug: { "/setup": { text: "download", file: "setup.mdx" } },
    apiDocs: { "setup.mdx|./src.ts|Options": { symbol: "Options", props: [{ name: "cacheDir" }] } },
  });
  assert.equal(full.complete, true);
  assert.equal(full.find("download")[0].href, "/docs/setup");
  assert.equal(full.find("cacheDir")[0].href, "/docs/setup#api-Options");
});

test("search keeps CLI flags such as --minify searchable and trims the query", () => {
  const index = createSearchIndex([
    page({ searchText: "wake build --minify for production" }),
  ]);

  assert.deepEqual(searchDocs(index, "  \n--minify\t  ").map((item) => item.slug), ["/"]);
});

test("a separately loaded corpus makes body text searchable without bloating page metadata", () => {
  const metadata = page({ searchText: undefined });
  const index = createSearchIndex([metadata], {}, {}, { index: "public_path --minify" });

  assert.deepEqual(searchDocs(index, "public_path").map((item) => item.slug), ["/"]);
});

test("lazy section results keep duplicate anchors, ranking and hidden pages without loading content", () => {
  const route = page({ headings: undefined, load() { assert.fail("search loaded a page"); } });
  const hidden = page({ id: "secret", hidden: true });
  const sections = { index: [["Repeat", "repeat"], ["Repeat", "repeat-1"]], secret: [["Repeat", "private"]] };
  assert.deepEqual(searchDocs(createSearchIndex([route]), "Repeat"), []);
  const index = createSearchIndex([route, hidden], {}, { section: "章节" }, { index: "Repeat" }, sections);
  assert.deepEqual(searchDocs(index, "Repeat").map(({ slug, kind }) => [slug, kind]), [
    ["/#repeat", "章节"], ["/#repeat-1", "章节"], ["/", "Start"],
  ]);
  const legacy = page({ headings: [{ depth: 1, title: "Repeat", id: "top" }, { depth: 2, title: "Repeat", id: "repeat" }] });
  assert.deepEqual(searchDocs(createSearchIndex([legacy]), "Repeat").map(item => item.slug), ["/#repeat"]);
});

test("search applies NFKC normalization and lowercase matching", () => {
  const index = createSearchIndex([page({ title: "Wake CLI" })]);

  assert.deepEqual(searchDocs(index, "ＷＡＫＥ").map((item) => item.slug), ["/"]);
});

test("compact routes join summaries, body, headings and API props by canonical slug", () => {
  const slug = "/guide/%E6%96%87";
  const nav = { group: "Guide", section: "Reference" };
  const routes = [
    { title: "Welcome", slug: "/", nav },
    { title: "Widget", slug, nav, load() { assert.fail("search loaded the page"); } },
    { title: "Secret", slug: "/hidden", hidden: true },
  ];
  const apiDocs = {
    "manual/guide/文/index.mdx|../src/test.ts|Props": { symbol: "Props", props: [{ name: "uniqueProp" }] },
  };
  const corpus = {
    "/": { text: "Welcome" },
    [slug]: { description: "uniqueSummary", text: "uniqueBody", file: "manual/guide/文/index.mdx",
      sections: [["uniqueSection", "unique-1"]] },
    "/hidden": { description: "neverShown" },
  };
  const initial = createSearchIndex(routes, apiDocs);
  assert.deepEqual(searchDocs(initial, "").map(item => item.title), ["Welcome", "Widget"]);
  assert.equal(searchDocs(initial, "Widget")[0].kind, "Guide / Reference");
  assert.deepEqual(searchDocs(initial, "uniqueBody"), []);
  const index = createSearchIndex(routes, apiDocs, {}, corpus);
  assert.equal(searchDocs(index, "uniqueSummary")[0].slug, slug);
  assert.equal(searchDocs(index, "uniqueBody")[0].detail, "uniqueSummary");
  assert.equal(searchDocs(index, "uniqueSection")[0].slug, slug + "#unique-1");
  assert.equal(searchDocs(index, "uniqueProp")[0].slug, slug + "#api-Props");
  assert.deepEqual(searchDocs(index, "neverShown"), []);
});

test("multiple query words use AND matching across fields", () => {
  const index = createSearchIndex([
    page({ title: "Fast compiler", searchText: "Implemented in Rust" }),
    page({
      title: "Fast preview",
      description: "Browser tooling",
      slug: "/preview",
      searchText: "Browser runtime",
    }),
  ]);

  assert.deepEqual(searchDocs(index, "fast   rust").map((item) => item.slug), ["/"]);
  assert.deepEqual(searchDocs(index, "fast missing"), []);
});

test("stable weighted ranking prefers exact title, then prefix, then body", () => {
  const index = createSearchIndex([
    page({ title: "Guide A", slug: "/body-a", searchText: "minify output" }),
    page({ title: "Minify options", slug: "/prefix" }),
    page({ title: "Minify", slug: "/exact" }),
    page({ title: "Guide B", slug: "/body-b", searchText: "minify output" }),
  ]);

  assert.deepEqual(searchDocs(index, "minify").map((item) => item.slug), [
    "/exact",
    "/prefix",
    "/body-a",
    "/body-b",
  ]);
});

test("hidden pages, headings, and props never enter the index", () => {
  const hidden = page({
    file: "docs/hidden.mdx",
    title: "Secret",
    slug: "/secret",
    hidden: true,
    headings: [{ depth: 2, title: "Hidden heading", id: "hidden-heading" }],
    searchText: "private marker",
  });
  const apiDocs = {
    "docs/hidden.mdx|../src/secret.ts|SecretProps": {
      symbol: "SecretProps",
      props: [{ name: "secretProp", description: "private marker", type_text: "string" }],
    },
  };
  const index = createSearchIndex([hidden], apiDocs);

  assert.deepEqual(searchDocs(index, "secret"), []);
  assert.deepEqual(searchDocs(index, ""), []);
});

test("blank queries suggest visible pages only in source order", () => {
  const pages = Array.from({ length: 10 }, (_, index) => page({
    title: `Page ${index}`,
    slug: `/page-${index}`,
    headings: [{ depth: 2, title: `Heading ${index}`, id: `heading-${index}` }],
  }));
  const index = createSearchIndex(pages);
  const results = searchDocs(index, "  \t ");

  assert.equal(results.length, 8);
  assert.ok(results.every((item) => item.type === "page"));
  assert.deepEqual(results.map((item) => item.slug), pages.slice(0, 8).map((item) => item.slug));
});

test("API prop results remain searchable with localized labels", () => {
  const apiDocs = {
    "docs/index.mdx|../src/button.tsx|ButtonProps": {
      symbol: "ButtonProps",
      props: [{ name: "disabled", description: "Disables interaction", type_text: "boolean" }],
    },
  };
  const index = createSearchIndex([page()], apiDocs, { section: "章节", prop: "属性" });

  assert.deepEqual(searchDocs(index, "disabled"), [{
    title: "disabled",
    detail: "Wake",
    slug: "/#api-ButtonProps",
    kind: "属性",
    type: "prop",
  }]);
});

test("route identity is canonical across direct refresh and client navigation", () => {
  const encoded = "/100%25%20%23%20%E4%B8%AD%E6%96%87";
  const routePath = { decoded: "/100% # 中文", encoded };
  const routePage = page({ slug: encoded, routePath });

  assert.deepEqual(canonicalRoutePath("/100%25%20%23%20%e4%b8%ad%e6%96%87/"), routePath);
  assert.deepEqual(routePathFromDecoded("/100% # 中文"), routePath);
  assert.equal(routePathFromLocation("/docs/", "/docs").encoded, "/");
  assert.deepEqual(routePathFromLocation("/docs/", "/docs" + encoded), routePath);
  assert.equal(docsRouteHref("/docs/", encoded), "/docs" + encoded);
  assert.equal(docsRouteHref("/docs/", "/"), "/docs/");
  assert.equal(findPageForPath([routePage], encoded), routePage);
  assert.equal(findPageForPath([routePage], "/100%25%20%23%20%e4%b8%ad%e6%96%87"), routePage);
  const compact = { slug: encoded };
  assert.equal(findPageForPath([compact], "/100%25%20%23%20%e4%b8%ad%e6%96%87/"), compact);
  assert.equal(findPageForPath([compact], "/100%2525%20%23%20%E4%B8%AD%E6%96%87"), undefined);
  assert.equal(findPageForPath([{ slug: "/nested" }], "/nested/").slug, "/nested");

  assert.equal(canonicalRoutePath("/%"), null);
  assert.equal(canonicalRoutePath("/%2F"), null);
  assert.equal(canonicalRoutePath("/%5C"), null);
  assert.equal(routePathFromDecoded("/bad\\name"), null);
  assert.equal(canonicalRoutePath("/100%2525").encoded, "/100%2525");
});
