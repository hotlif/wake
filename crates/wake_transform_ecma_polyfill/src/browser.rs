//! Capability checks for the canonical one-import @crab-dev/wake-polyfill entries.
//! Keep the normal resolution context of each wrapper and let the existing
//! dynamic-import linker deduplicate core-js dependencies and order evaluation.
pub fn browser_entry(module: &str, source: &str, split: bool) -> Option<String> {
    let test = probe(module)?;
    let path = format!("core-js/modules/{module}.js");
    // User-provided entries may do arbitrary work. Never replace them.
    if source.trim() != format!("import '{path}'") {
        return None;
    }
    let load = if split { "await import" } else { "require" };
    Some(format!("if (!({test})) {{ {load}('{path}'); }}"))
}

fn probe(module: &str) -> Option<&'static str> {
    Some(match module {
        "es.aggregate-error" => r#"typeof AggregateError==='function'"#,
        "es.aggregate-error.cause" => {
            r#"typeof AggregateError==='function'&&new AggregateError([], '', {cause:1}).cause===1"#
        }
        "es.array-buffer.detached" => r#"'detached' in ArrayBuffer.prototype"#,
        "es.array-buffer.transfer" => r#"typeof ArrayBuffer.prototype.transfer==='function'"#,
        "es.array-buffer.transfer-to-fixed-length" => {
            r#"typeof ArrayBuffer.prototype.transferToFixedLength==='function'"#
        }
        "es.array.at" => r#"typeof Array.prototype.at==='function'"#,
        "es.array.find-last" => r#"typeof Array.prototype.findLast==='function'"#,
        "es.array.find-last-index" => r#"typeof Array.prototype.findLastIndex==='function'"#,
        "es.array.from-async" => r#"typeof Array.fromAsync==='function'"#,
        "es.array.push" => r#"typeof Array.prototype.push==='function'"#,
        "es.array.reduce" => r#"typeof Array.prototype.reduce==='function'"#,
        "es.array.reduce-right" => r#"typeof Array.prototype.reduceRight==='function'"#,
        "es.array.slice" => r#"typeof Array.prototype.slice==='function'"#,
        "es.array.sort" => {
            r#"typeof Array.prototype.sort==='function'&&(typeof Array.prototype.toSorted==='function'||[0,1,2,3,4,5,6,7,8,9,10,11].sort(function(){return 0}).every(function(x,i){return x===i}))"#
        }
        "es.array.splice" => r#"typeof Array.prototype.splice==='function'"#,
        "es.array.to-reversed" => r#"typeof Array.prototype.toReversed==='function'"#,
        // core-js 3.52.0 forces this patch on V8 >= 10.6 (Chromium 572892457).
        // An indexed setter on Array.prototype would invalidate V8's fast array
        // paths globally. Check the affected engine without mutating prototypes.
        "es.array.to-sorted" => {
            r#"typeof Array.prototype.toSorted==='function'&&!(typeof navigator!=='undefined'&&/Chrome\/(?:10[6-9]|1[1-9]\d|[2-9]\d{2}|\d{4,})\b/.test(navigator.userAgent))"#
        }
        "es.array.to-spliced" => r#"typeof Array.prototype.toSpliced==='function'"#,
        "es.array.unscopables.flat" => {
            r#"Array.prototype[Symbol.unscopables]&&Array.prototype[Symbol.unscopables].flat"#
        }
        "es.array.unscopables.flat-map" => {
            r#"Array.prototype[Symbol.unscopables]&&Array.prototype[Symbol.unscopables].flatMap"#
        }
        "es.array.unshift" => r#"typeof Array.prototype.unshift==='function'"#,
        "es.array.with" => r#"typeof Array.prototype.with==='function'"#,
        "es.async-disposable-stack.constructor" => r#"typeof AsyncDisposableStack==='function'"#,
        "es.async-iterator.async-dispose" => {
            r#"typeof (async function*(){})()[Symbol.asyncDispose]==='function'"#
        }
        "es.data-view.get-float16" => r#"typeof DataView.prototype.getFloat16==='function'"#,
        "es.data-view.set-float16" => r#"typeof DataView.prototype.setFloat16==='function'"#,
        "es.disposable-stack.constructor" => r#"typeof DisposableStack==='function'"#,
        "es.error.cause" => r#"new Error('',{cause:1}).cause===1"#,
        "es.error.is-error" => r#"typeof Error.isError==='function'"#,
        "es.global-this" => r#"typeof globalThis!=='undefined'"#,
        "es.iterator.chunks" => {
            r#"typeof Iterator==='function'&&typeof Iterator.prototype.chunks==='function'"#
        }
        "es.iterator.concat" => {
            r#"typeof Iterator==='function'&&typeof Iterator.concat==='function'"#
        }
        "es.iterator.constructor" => r#"typeof Iterator==='function'"#,
        "es.iterator.dispose" => {
            r#"typeof Iterator==='function'&&typeof Iterator.prototype[Symbol.dispose]==='function'"#
        }
        "es.iterator.drop" => {
            r#"typeof Iterator==='function'&&typeof Iterator.prototype.drop==='function'"#
        }
        "es.iterator.every" => {
            r#"typeof Iterator==='function'&&typeof Iterator.prototype.every==='function'"#
        }
        "es.iterator.filter" => {
            r#"typeof Iterator==='function'&&typeof Iterator.prototype.filter==='function'"#
        }
        "es.iterator.find" => {
            r#"typeof Iterator==='function'&&typeof Iterator.prototype.find==='function'"#
        }
        "es.iterator.flat-map" => {
            r#"typeof Iterator==='function'&&typeof Iterator.prototype.flatMap==='function'"#
        }
        "es.iterator.for-each" => {
            r#"typeof Iterator==='function'&&typeof Iterator.prototype.forEach==='function'"#
        }
        "es.iterator.from" => r#"typeof Iterator==='function'&&typeof Iterator.from==='function'"#,
        "es.iterator.includes" => {
            r#"typeof Iterator==='function'&&typeof Iterator.prototype.includes==='function'"#
        }
        "es.iterator.join" => {
            r#"typeof Iterator==='function'&&typeof Iterator.prototype.join==='function'"#
        }
        "es.iterator.map" => {
            r#"typeof Iterator==='function'&&typeof Iterator.prototype.map==='function'"#
        }
        "es.iterator.reduce" => {
            r#"typeof Iterator==='function'&&typeof Iterator.prototype.reduce==='function'"#
        }
        "es.iterator.some" => {
            r#"typeof Iterator==='function'&&typeof Iterator.prototype.some==='function'"#
        }
        "es.iterator.take" => {
            r#"typeof Iterator==='function'&&typeof Iterator.prototype.take==='function'"#
        }
        "es.iterator.to-array" => {
            r#"typeof Iterator==='function'&&typeof Iterator.prototype.toArray==='function'"#
        }
        "es.iterator.windows" => {
            r#"typeof Iterator==='function'&&typeof Iterator.prototype.windows==='function'"#
        }
        "es.iterator.zip" => r#"typeof Iterator==='function'&&typeof Iterator.zip==='function'"#,
        "es.iterator.zip-keyed" => {
            r#"typeof Iterator==='function'&&typeof Iterator.zipKeyed==='function'"#
        }
        "es.json.is-raw-json" => r#"typeof JSON.isRawJSON==='function'"#,
        "es.json.parse" => r#"JSON.parse('1',function(k,v,c){return c&&c.source})==='1'"#,
        "es.json.raw-json" => r#"typeof JSON.rawJSON==='function'"#,
        "es.json.stringify" => r#"JSON.stringify('\ud800')==='\"\\ud800\"'"#,
        "es.map.get-or-insert" => r#"typeof Map.prototype.getOrInsert==='function'"#,
        "es.map.get-or-insert-computed" => {
            r#"typeof Map.prototype.getOrInsertComputed==='function'"#
        }
        "es.map.group-by" => r#"typeof Map.groupBy==='function'"#,
        "es.math.f16round" => r#"typeof Math.f16round==='function'"#,
        "es.math.hypot" => r#"typeof Math.hypot==='function'"#,
        "es.math.sum-precise" => r#"typeof Math.sumPrecise==='function'"#,
        "es.object.freeze" => r#"typeof Object.freeze==='function'"#,
        "es.object.from-entries" => r#"typeof Object.fromEntries==='function'"#,
        "es.object.group-by" => r#"typeof Object.groupBy==='function'"#,
        "es.object.has-own" => r#"typeof Object.hasOwn==='function'"#,
        "es.object.is-frozen" => r#"typeof Object.isFrozen==='function'"#,
        "es.promise.all-settled" => r#"typeof Promise.allSettled==='function'"#,
        "es.promise.any" => r#"typeof Promise.any==='function'"#,
        "es.promise.try" => r#"typeof Promise.try==='function'"#,
        "es.promise.with-resolvers" => r#"typeof Promise.withResolvers==='function'"#,
        "es.reflect.to-string-tag" => r#"Reflect[Symbol.toStringTag]==='Reflect'"#,
        "es.regexp.constructor" => r#"typeof RegExp==='function'"#,
        "es.regexp.escape" => r#"typeof RegExp.escape==='function'"#,
        "es.regexp.flags" => r#"'flags' in RegExp.prototype"#,
        "es.set.difference.v2" => r#"typeof Set.prototype.difference==='function'"#,
        "es.set.intersection.v2" => r#"typeof Set.prototype.intersection==='function'"#,
        "es.set.is-disjoint-from.v2" => r#"typeof Set.prototype.isDisjointFrom==='function'"#,
        "es.set.is-subset-of.v2" => r#"typeof Set.prototype.isSubsetOf==='function'"#,
        "es.set.is-superset-of.v2" => r#"typeof Set.prototype.isSupersetOf==='function'"#,
        "es.set.symmetric-difference.v2" => {
            r#"typeof Set.prototype.symmetricDifference==='function'"#
        }
        "es.set.union.v2" => r#"typeof Set.prototype.union==='function'"#,
        "es.string.at-alternative" => r#"'ab'.at&&'ab'.at(-1)==='b'"#,
        "es.string.is-well-formed" => r#"typeof String.prototype.isWellFormed==='function'"#,
        "es.string.match-all" => r#"typeof String.prototype.matchAll==='function'"#,
        "es.string.pad-end" => r#"typeof String.prototype.padEnd==='function'"#,
        "es.string.pad-start" => r#"typeof String.prototype.padStart==='function'"#,
        "es.string.replace-all" => r#"typeof String.prototype.replaceAll==='function'"#,
        "es.string.to-well-formed" => r#"typeof String.prototype.toWellFormed==='function'"#,
        "es.suppressed-error.constructor" => r#"typeof SuppressedError==='function'"#,
        "es.symbol.async-dispose" => r#"typeof Symbol.asyncDispose==='symbol'"#,
        "es.symbol.description" => r#"'description' in Symbol.prototype"#,
        "es.symbol.dispose" => r#"typeof Symbol.dispose==='symbol'"#,
        "es.symbol.match-all" => r#"typeof Symbol.matchAll==='symbol'"#,
        "es.typed-array.at" => r#"typeof Uint8Array.prototype.at==='function'"#,
        "es.typed-array.find-last" => r#"typeof Uint8Array.prototype.findLast==='function'"#,
        "es.typed-array.find-last-index" => {
            r#"typeof Uint8Array.prototype.findLastIndex==='function'"#
        }
        "es.typed-array.set" => r#"typeof Uint8Array.prototype.set==='function'"#,
        "es.typed-array.sort" => {
            r#"typeof Uint8Array.prototype.sort==='function'&&(typeof Uint8Array.prototype.toSorted==='function'||Uint16Array.from({length:516},function(_,i){return i}).sort(function(){return 0}).every(function(x,i){return x===i}))"#
        }
        "es.typed-array.to-reversed" => r#"typeof Uint8Array.prototype.toReversed==='function'"#,
        "es.typed-array.to-sorted" => r#"typeof Uint8Array.prototype.toSorted==='function'"#,
        "es.typed-array.with" => r#"typeof Uint8Array.prototype.with==='function'"#,
        "es.uint8-array.from-base64" => r#"typeof Uint8Array.fromBase64==='function'"#,
        "es.uint8-array.from-hex" => r#"typeof Uint8Array.fromHex==='function'"#,
        "es.uint8-array.set-from-base64" => {
            r#"typeof Uint8Array.prototype.setFromBase64==='function'"#
        }
        "es.uint8-array.set-from-hex" => r#"typeof Uint8Array.prototype.setFromHex==='function'"#,
        "es.uint8-array.to-base64" => r#"typeof Uint8Array.prototype.toBase64==='function'"#,
        "es.uint8-array.to-hex" => r#"typeof Uint8Array.prototype.toHex==='function'"#,
        "es.weak-map.get-or-insert" => r#"typeof WeakMap.prototype.getOrInsert==='function'"#,
        "es.weak-map.get-or-insert-computed" => {
            r#"typeof WeakMap.prototype.getOrInsertComputed==='function'"#
        }
        _ => return None,
    })
}
#[cfg(test)]
mod tests {
    #[test]
    fn every_pinned_module_has_a_probe() {
        for name in wake_browserslist::PolyfillSet::modules() {
            assert!(super::probe(name).is_some(), "{name}");
        }
        assert!(super::browser_entry("es.array.at", "custom();", true).is_none());
    }
}
