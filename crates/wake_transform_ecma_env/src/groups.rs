/// RegExp.prototype symbol operations consult the instance's exec. Populate both
/// the ordinary groups object and indices.groups for /d without changing slots.
pub const GROUPS_HELPER: &str = r#"function(re,names){
    function groups(values){
        var out=Object.create(null);
        for(var n=0;n<names.length;n++){
            var name=names[n];
            if(name!==null && (out[name]===void 0 || values[n+1]!==void 0))out[name]=values[n+1];
        }
        return out;
    }
    Object.defineProperty(re,"exec",{configurable:true,writable:true,value:function(text){
        var result=RegExp.prototype.exec.call(this,text);
        if(result!==null){
            result.groups=groups(result);
            if(result.indices)result.indices.groups=groups(result.indices);
        }
        return result;
    }});
    return re;
}"#;

pub(crate) fn capture_slots(pattern: &str) -> Option<(String, Vec<Option<&str>>)> {
    let mut slots = Vec::new();
    let mut seen = wake_common::FxHashSet::default();
    let mut duplicate = false;
    let mut input = pattern.chars();
    let mut class = false;
    let mut out = String::new();
    while let Some(c) = input.next() {
        out.push(c);
        match c {
            '\\' => {
                let ch = input.next()?;
                if ch == 'k' && !class {
                    return None;
                }
                out.push(ch);
            }
            '[' => class = true,
            ']' => class = false,
            '(' if !class => {
                let suffix = input.as_str();
                if let Some(rest) = suffix.strip_prefix("?<") {
                    if rest.starts_with(['=', '!']) {
                        continue;
                    }
                    let (name, tail) = rest.split_once('>')?;
                    if name.contains('\\') {
                        return None;
                    }
                    duplicate |= !seen.insert(name);
                    slots.push(Some(name));
                    input = tail.chars();
                } else if !suffix.starts_with('?') {
                    slots.push(None)
                }
            }
            _ => {}
        }
    }
    duplicate.then_some((out, slots))
}
