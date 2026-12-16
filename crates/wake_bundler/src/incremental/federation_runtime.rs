use crate::loader::push_js_string;

use wake_ecma_codegen::GeneratedModuleRuntimeCapabilities;

pub(super) fn append_federation_runtime_bridge(
    output: &mut String,
    require_name: &str,
    global_name: &str,
    build_scoped: bool,
    compact: bool,
) {
    let options = if build_scoped {
        if compact {
            ",{name:__wake_federation_asset_context__.name,buildId:__wake_federation_asset_context__.buildId,expose:x}"
        } else {
            ",{name:__wake_federation_asset_context__.name,buildId:__wake_federation_asset_context__.buildId,expose:expose}"
        }
    } else {
        ""
    };
    if compact {
        output.push_str(&format!(
            "{require_name}.runtimeImport=function(s,x){{var b={global_name}[Symbol.for('wake.federation.v1')];if(!b||typeof b.loadRemote!='function'){{var e=new Error('wake federation runtime is not installed');e.code='FED_RUNTIME_ABI';return Promise.reject(e)}}return b.loadRemote(s{options})}};"
        ));
    } else {
        output.push_str(&format!(
            "{require_name}.runtimeImport = function (specifier, expose) {{\n  var broker = {global_name}[Symbol.for(\"wake.federation.v1\")];\n  if (!broker || typeof broker.loadRemote !== \"function\") {{\n    var error = new Error(\"wake federation runtime is not installed\");\n    error.code = \"FED_RUNTIME_ABI\";\n    return Promise.reject(error);\n  }}\n  return broker.loadRemote(specifier{options});\n}};\n"
        ));
    }
}

pub(super) enum RuntimeLayout {
    Readable,
    Compact { may_export_default: bool },
    Split,
}

/// Install only services proven live by finalized typed module metadata. These assignments run in
/// the outer runtime, never inside a user factory, so source bindings named require/Promise/Object
/// or globalThis cannot capture compiler-owned intrinsics.
pub(super) fn append_typed_runtime_services(
    out: &mut String,
    require_name: &str,
    global_name: &str,
    capabilities: &GeneratedModuleRuntimeCapabilities,
    layout: RuntimeLayout,
) {
    let compact = matches!(layout, RuntimeLayout::Compact { .. });
    let split_runtime = matches!(layout, RuntimeLayout::Split);
    let push = |out: &mut String, compact_text: String, readable_text: String| {
        out.push_str(if compact {
            &compact_text
        } else {
            &readable_text
        });
    };
    if capabilities.meta_url {
        let value = if split_runtime {
            format!(
                "typeof {global_name}.document!='undefined'?new {global_name}.URL(__wake__.publicPath||'.',{global_name}.document.baseURI).href:typeof {global_name}.location!='undefined'?{global_name}.location.href:''"
            )
        } else {
            format!(
                "typeof {global_name}.document!='undefined'?{global_name}.document.baseURI:typeof {global_name}.location!='undefined'?{global_name}.location.href:''"
            )
        };
        push(
            out,
            format!("{require_name}.metaUrl=function(){{return {value}}};"),
            format!("{require_name}.metaUrl = function () {{ return {value}; }};\n"),
        );
    }
    if capabilities.external_require {
        let (compact_body, readable_body) = if split_runtime {
            (
                "if(__wake__.nreq)return __wake__.nreq(s);throw new Error('wake: external require is unavailable')",
                "if (__wake__.nreq) return __wake__.nreq(specifier); throw new Error(\"wake: external require is unavailable\");",
            )
        } else {
            (
                "if(typeof require==='function')return require(s);throw new Error('wake: external require is unavailable')",
                "if (typeof require === \"function\") return require(specifier); throw new Error(\"wake: external require is unavailable\");",
            )
        };
        push(
            out,
            format!("{require_name}.external=function(s){{{compact_body}}};"),
            format!("{require_name}.external = function (specifier) {{ {readable_body} }};\n"),
        );
    }
    if capabilities.promise_resolve {
        push(
            out,
            format!(
                "{require_name}.promiseResolve=function(v){{return {global_name}.Promise.resolve(v)}};"
            ),
            format!(
                "{require_name}.promiseResolve = function (value) {{ return {global_name}.Promise.resolve(value); }};\n"
            ),
        );
    }
    for (needed, member, host_member) in [
        (capabilities.object_assign, "objectAssign", "assign"),
        (capabilities.object_keys, "objectKeys", "keys"),
        (
            capabilities.object_define_property,
            "objectDefineProperty",
            "defineProperty",
        ),
    ] {
        if needed {
            push(
                out,
                format!("{require_name}.{member}={global_name}.Object.{host_member};"),
                format!("{require_name}.{member} = {global_name}.Object.{host_member};\n"),
            );
        }
    }
    // A readable split runtime can also load minified factories. d(exports, name,
    // descriptor) keeps a live binding. d(exports, value) captures a default snapshot,
    // even for undefined or falsy values. Both infer the getter's name from "get".
    if capabilities.live_export_getter && !compact && !split_runtime {
        out.push_str(&format!(
            "{require_name}.d=function(o,k,f){{{require_name}.objectDefineProperty(o,k,{{enumerable:!0,get:f.get}})}};\n"
        ));
    } else if capabilities.object_define_property && (compact || split_runtime) {
        if matches!(
            layout,
            RuntimeLayout::Compact {
                may_export_default: false
            }
        ) {
            out.push_str(&format!(
                "{require_name}.d=function(o,k,f){{{require_name}.objectDefineProperty(o,k,{{enumerable:!0,get:f.get}})}};"
            ));
        } else {
            out.push_str(&format!(
                "{require_name}.d=function(o,k,f){{{require_name}.objectDefineProperty(o,f?k:\"default\",{{enumerable:!0,get:(f||{{get:function(){{return k}}}}).get}})}};"
            ));
        }
    }
}

pub(super) fn append_federation_asset_context(
    output: &mut String,
    global_name: &str,
    container: &str,
    compact: bool,
) {
    if compact {
        output.push_str(&format!(
            "var __wake_federation_asset_contexts__={global_name}[Symbol.for('wake.federation.asset-contexts.v1')],__wake_federation_asset_context__=__wake_federation_asset_contexts__ instanceof Map?__wake_federation_asset_contexts__.get(import.meta.url):void 0;if(!__wake_federation_asset_context__||__wake_federation_asset_context__.name!=="
        ));
        push_js_string(output, container);
        output.push_str(
            "){var __wake_federation_context_error__=new Error('wake federation asset execution context is missing or mismatched');__wake_federation_context_error__.code='FED_RUNTIME_ABI';throw __wake_federation_context_error__}",
        );
    } else {
        output.push_str(&format!(
            "var __wake_federation_asset_contexts__ = {global_name}[Symbol.for(\"wake.federation.asset-contexts.v1\")];\nvar __wake_federation_asset_context__ = __wake_federation_asset_contexts__ instanceof Map ? __wake_federation_asset_contexts__.get(import.meta.url) : undefined;\nif (!__wake_federation_asset_context__ || __wake_federation_asset_context__.name !== "
        ));
        push_js_string(output, container);
        output.push_str(
            ") {\n  var __wake_federation_context_error__ = new Error(\"wake federation asset execution context is missing or mismatched\");\n  __wake_federation_context_error__.code = \"FED_RUNTIME_ABI\";\n  throw __wake_federation_context_error__;\n}\n",
        );
    }
}

fn append_federation_bundle_runtime_slot(
    output: &mut String,
    global_name: &str,
    container: &str,
    token: &str,
    create: bool,
) {
    output.push_str(
        "var __wake_federation_bundle_runtimes_symbol__ = Symbol.for(\"wake.federation.bundle-runtimes.v1\");\nvar __wake_federation_bundle_runtimes__ = ",
    );
    output.push_str(global_name);
    output.push_str("[__wake_federation_bundle_runtimes_symbol__];\n");
    if create {
        output.push_str(
            "if (__wake_federation_bundle_runtimes__ === undefined) {\n  __wake_federation_bundle_runtimes__ = new Map();\n  Object.defineProperty(",
        );
        output.push_str(global_name);
        output.push_str(", __wake_federation_bundle_runtimes_symbol__, { value: __wake_federation_bundle_runtimes__, configurable: false });\n}\n");
    }
    output.push_str("if (!(__wake_federation_bundle_runtimes__ instanceof Map)) {\n  var __wake_federation_registry_error__ = new Error(\"wake federation bundle runtime registry is incompatible\");\n  __wake_federation_registry_error__.code = \"FED_RUNTIME_ABI\";\n  throw __wake_federation_registry_error__;\n}\nvar __wake_federation_runtime_key__ = ");
    push_js_string(output, container);
    output.push_str(" + \"\\0\" + __wake_federation_asset_context__.buildId + \"\\0\" + ");
    push_js_string(output, token);
    output.push_str(";\nvar __wake_federation_runtime_slot__ = __wake_federation_bundle_runtimes__.get(__wake_federation_runtime_key__);\n");
    if create {
        output.push_str("if (__wake_federation_runtime_slot__ === undefined) {\n  __wake_federation_runtime_slot__ = Object.create(null);\n  __wake_federation_bundle_runtimes__.set(__wake_federation_runtime_key__, __wake_federation_runtime_slot__);\n}\n");
    }
}

pub(super) fn scope_federation_entry_runtime(
    mut prelude: String,
    token: &str,
    container: &str,
) -> String {
    let runtime = format!("g.{token}");
    let marker = format!("var __wake__ = {runtime}");
    let position = prelude
        .find(&marker)
        .expect("readable Wake entry runtime marker");
    let mut scoped = String::new();
    append_federation_asset_context(&mut scoped, "g", container, false);
    append_federation_bundle_runtime_slot(&mut scoped, "g", container, token, true);
    prelude.insert_str(position, &scoped);
    prelude.replace(&runtime, "__wake_federation_runtime_slot__.runtime")
}

pub(super) fn scope_federation_async_runtime(
    mut prelude: String,
    token: &str,
    container: &str,
) -> String {
    let marker = format!("var __wake__ = g.{token};");
    let position = prelude
        .find(&marker)
        .expect("readable Wake async runtime marker");
    let mut scoped = String::new();
    append_federation_asset_context(&mut scoped, "g", container, false);
    append_federation_bundle_runtime_slot(&mut scoped, "g", container, token, false);
    scoped.push_str(
        "var __wake__ = __wake_federation_runtime_slot__ && __wake_federation_runtime_slot__.runtime;",
    );
    prelude.replace_range(position..position + marker.len(), &scoped);
    prelude
}

pub(super) fn append_federation_shared_bridge(
    output: &mut String,
    require_name: &str,
    global_name: &str,
    container: &str,
    build_scoped: bool,
    compact: bool,
) {
    if compact {
        output.push_str(&format!(
            "{require_name}.shared=function(k,s){{var c={global_name}[Symbol.for('wake.federation.share-contexts.v1')],x=c&&c["
        ));
        push_js_string(output, container);
        if build_scoped {
            output.push_str("]&&c[");
            push_js_string(output, container);
            output.push_str("][__wake_federation_asset_context__.buildId");
        }
        output.push_str("];if(!x||typeof x.getSync!='function'){var e=new Error('wake federation share context is not initialized');e.code='FED_SHARE_UNSATISFIABLE';throw e}return x.getSync(k,s)};");
    } else {
        output.push_str(&format!(
            "{require_name}.shared = function (shareKey, scope) {{\n  var contexts = {global_name}[Symbol.for(\"wake.federation.share-contexts.v1\")];\n  var context = contexts && contexts["
        ));
        push_js_string(output, container);
        if build_scoped {
            output.push_str("] && contexts[");
            push_js_string(output, container);
            output.push_str("][__wake_federation_asset_context__.buildId");
        }
        output.push_str("];\n  if (!context || typeof context.getSync !== \"function\") {\n    var error = new Error(\"wake federation share context is not initialized\");\n    error.code = \"FED_SHARE_UNSATISFIABLE\";\n    throw error;\n  }\n  return context.getSync(shareKey, scope);\n};\n");
    }
}

pub(super) fn append_federation_expose_export(
    output: &mut String,
    global_name: &str,
    entry_name: &str,
    container: &str,
    expose: &str,
    build_scoped: bool,
    compact: bool,
) {
    if compact {
        output.push_str(&format!(
            "var __wf={global_name}[Symbol.for('wake.federation.exposes.v1')]||({global_name}[Symbol.for('wake.federation.exposes.v1')]={{}}),__wc=__wf["
        ));
        push_js_string(output, container);
        output.push_str("]||(__wf[");
        push_js_string(output, container);
        output.push_str("]={});__wc[");
        if build_scoped {
            output.push_str("__wake_federation_asset_context__.buildId]||(__wc[__wake_federation_asset_context__.buildId]={});__wc=__wc[__wake_federation_asset_context__.buildId];__wc[");
        }
        push_js_string(output, expose);
        output.push_str(&format!("]={entry_name};"));
    } else {
        output.push_str(&format!(
            "var __wake_federation_exposes__ = {global_name}[Symbol.for(\"wake.federation.exposes.v1\")] || ({global_name}[Symbol.for(\"wake.federation.exposes.v1\")] = {{}});\nvar __wake_federation_container__ = __wake_federation_exposes__["
        ));
        push_js_string(output, container);
        output.push_str("] || (__wake_federation_exposes__[");
        push_js_string(output, container);
        output.push_str("] = {});\n__wake_federation_container__[");
        if build_scoped {
            output.push_str("__wake_federation_asset_context__.buildId] || (__wake_federation_container__[__wake_federation_asset_context__.buildId] = {});\n__wake_federation_container__ = __wake_federation_container__[__wake_federation_asset_context__.buildId];\n__wake_federation_container__[");
        }
        push_js_string(output, expose);
        output.push_str(&format!("] = {entry_name};\n"));
    }
}
