// Run from the repo root with Node 24 --experimental-vm-modules. Parse only,
// never execute fixture code. Arguments are the unpacked upstream roots.
import {readFileSync} from "node:fs";
import {stripTypeScriptTypes} from "node:module";
import {SourceTextModule, Script} from "node:vm";
import {createHash} from "node:crypto";

const [, , babel, ts] = process.argv;
const roots = {
    babel: babel + "/packages/babel-parser/test/fixtures",
    typescript: ts + "/tsc/testdata/tests/cases",
};
function earlyError(src, suite, id) {
    // Consider errors that survive erasure. Duplicate imported names, for
    // example, can disappear with type-only imports, unlike catch bindings.
    if (!/constructor|#|catch|export\s+default|with\s*\(/.test(src)) return;
    let js;
    try {
        js = stripTypeScriptTypes(src);
    } catch (e) {
        if (e.code === "ERR_INVALID_TYPESCRIPT_SYNTAX" && /class can only have one constructor/.test(e.message)) return "duplicate-constructor";
        // Node's type stripper itself does not support with. Check the
        // upstream JS reference in strict mode instead.
        if (suite !== "typescript" || !e.message.includes("'with' statement") ||
            !/^[ \t]*export\b/m.test(src)) return;
        const file = id.split("/").pop().replace(/\.ts$/, ".js");
        const ref = readFileSync(ts + "/tsc/testdata/baselines/reference/" +
            id.split("/")[0] + "/" + file, "utf8");
        js = ref.split("//// [" + file + "]")[1];
        if (!js) throw new Error(id);
    }
    try {
        if (/^[ \t]*(export\b|import\s+[^('"\x60])/m.test(js)) new SourceTextModule(js);
        else new Script(js);
    } catch (e) {
        if (!(e instanceof SyntaxError)) throw e;
        if (e.message === "Duplicate export of 'default'") return "duplicate-default";
        if (/class (can|may) only have one constructor/.test(e.message)) return "duplicate-constructor";
        if (/Private field .*must be declared/.test(e.message)) return "private-scope";
        if (/already been declared/.test(e.message) && /catch\s*\(\s*[{[]/.test(js)) return "catch-binding";
        if (/Strict mode code may not include a with/.test(e.message)) return "strict-with";
    }
}
const errors = {};
for (const [suite, root] of Object.entries(roots)) {
    const {results} = JSON.parse(readFileSync("conformance/syntax/baseline/" + suite + ".json"));
    for (const [id, status] of Object.entries(results)) {
        if (!id.endsWith(".ts") || status.startsWith("skip:")) continue;
        const src = readFileSync(root + "/" + id, "utf8");
        const rule = earlyError(src, suite, id);
        if (rule) errors[suite + "/" + id] = {
            rule, sha256: createHash("sha256").update(src).digest("hex"),
        };
    }
}
console.log(JSON.stringify(errors, null, 2));
