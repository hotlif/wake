//! Maintainer-only snapshot update. Neither curl nor tar runs during a Wake build.
use serde_json::Value;
use sha2::{Digest, Sha256, Sha512};
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    process::Command,
};
use wake_browserslist::EcmaFeature;

type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Rows = BTreeMap<String, BTreeMap<String, String>>;

fn hex(bytes: &[u8]) -> String {
    let mut text = String::new();
    for byte in bytes {
        write!(text, "{byte:02x}").unwrap()
    }
    text
}
fn run(cmd: &mut Command) -> Result<Vec<u8>> {
    let out = cmd.output()?;
    if !out.status.success() {
        return Err(format!("{cmd:?}: {}", String::from_utf8_lossy(&out.stderr)).into());
    }
    Ok(out.stdout)
}

fn package(
    name: &str,
    source: &Value,
    local: Option<&Path>,
    base: &Path,
) -> Result<BTreeMap<String, Vec<u8>>> {
    let short = name.rsplit('/').next().unwrap();
    let version = source["version"].as_str().ok_or("missing version")?;
    let archive = base.join(format!("{short}-{version}.tgz"));
    if local.is_none() {
        let url = format!("https://registry.npmjs.org/{name}/-/{short}-{version}.tgz");
        let bytes = run(Command::new("curl").args(["-fsS", "--max-time", "60", &url]))?;
        if hex(&Sha512::digest(&bytes)) != source["archive_sha512"] {
            return Err(format!("{name}: archive checksum mismatch").into());
        }
        fs::write(&archive, bytes)?;
    }
    let mut files = BTreeMap::new();
    for (key, expected) in source["sha256"].as_object().ok_or("missing file hashes")? {
        let bytes = if let Some(dir) = local {
            fs::read(dir.join(name).join(key))?
        } else {
            run(Command::new("tar")
                .arg("-xOzf")
                .arg(&archive)
                .arg(format!("package/{key}")))?
        };
        if hex(&Sha256::digest(&bytes)) != *expected {
            return Err(format!("{name}/{key}: checksum mismatch").into());
        }
        files.insert(key.clone(), bytes);
    }
    let meta: Value = serde_json::from_slice(&files["package.json"])?;
    if meta["name"] != name
        || meta["version"] != version
        || meta["license"] != "MIT"
        || meta["license"] != source["license"]
    {
        return Err(format!("{name}: metadata or license mismatch").into());
    }
    Ok(files)
}

fn threshold(s: &str) -> Result<u64> {
    let parts = s
        .split('.')
        .map(str::parse::<u32>)
        .collect::<std::result::Result<Vec<_>, _>>()?;
    if parts.len() > 3 || parts[0] == u32::MAX || parts.iter().skip(1).any(|n| *n > 65535) {
        return Err(format!("invalid version {s}").into());
    }
    Ok(parts
        .iter()
        .enumerate()
        .map(|(i, &v)| u64::from(v) << (32 - i * 16))
        .sum())
}

fn matrix(
    out: &mut String,
    table: &str,
    keys: &[&str],
    rows: &Rows,
    engines: &[&str],
) -> Result<()> {
    writeln!(
        out,
        "pub static {table}: [[u64; {}]; {}] = [",
        engines.len(),
        keys.len()
    )?;
    for key in keys {
        let row = rows
            .get(*key)
            .ok_or_else(|| format!("missing upstream row {key}"))?;
        write!(out, "    [")?;
        for engine in engines {
            match row.get(*engine) {
                Some(v) => write!(out, "{},", threshold(v)?)?,
                None => out.push_str("X,"),
            }
        }
        writeln!(out, "], // {key}")?;
    }
    writeln!(out, "];")?;
    Ok(())
}

fn generate(babel: &BTreeMap<String, Vec<u8>>, core: &BTreeMap<String, Vec<u8>>) -> Result<String> {
    let mut syntax: Rows = serde_json::from_slice(&babel["data/plugins.json"])?;
    // Babel separates native syntax from engine-specific bugfixes.
    let fixes: Rows = serde_json::from_slice(&babel["data/plugin-bugfixes.json"])?;
    for (name, row) in fixes {
        if name.starts_with("transform-") {
            syntax.insert(name, row);
        }
    }
    let overrides: Rows = serde_json::from_str(include_str!("../data/overrides.json"))?;
    for (name, changes) in overrides {
        let row = syntax.get_mut(&name).ok_or("invalid syntax override")?;
        for (engine, value) in changes {
            if !row.contains_key(&engine) {
                return Err(format!("unknown override {name}/{engine}").into());
            }
            row.insert(engine, value);
        }
    }
    let api: Rows = serde_json::from_slice(&core["data.json"])?;
    let names: Vec<String> = serde_json::from_slice(&core["modules.json"])?;
    let modules = names
        .iter()
        .map(String::as_str)
        .filter(|k| k.starts_with("es."))
        .collect::<BTreeSet<_>>();
    if modules.is_empty() || api.keys().filter(|s| s.starts_with("es.")).count() != modules.len() {
        return Err("core-js module list mismatch".into());
    }
    // All engines share the capability floor. Keep per-engine thresholds
    // only for APIs for which Chrome 69 itself still needs a patch.
    let floor = threshold("69")?;
    let mut retained = Vec::new();
    for name in modules {
        let row = api.get(name).ok_or("missing API threshold")?;
        if row
            .get("chrome")
            .map(|v| threshold(v))
            .transpose()?
            .is_none_or(|v| v > floor)
        {
            retained.push(name);
        }
    }
    let modules = retained;
    let mut features = EcmaFeature::ALL;
    features.sort_by_key(|f| *f as usize);
    let plugins = features
        .iter()
        .enumerate()
        .map(|(i, f)| {
            assert_eq!(i, *f as usize);
            f.babel_plugin()
        })
        .collect::<Vec<_>>();
    for name in &plugins {
        if let Some(version) = syntax[*name].get("chrome")
            && threshold(version)? <= floor
        {
            return Err(format!("{name} is native at the Chrome 69 floor").into());
        }
    }
    let engines = syntax
        .values()
        .chain(api.values())
        .flat_map(|row| row.keys().map(String::as_str))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect::<Vec<_>>();
    let mut out = String::from(
        "// Generated by cargo xtask update-browserslist. See data/sources.json and data/LICENSE-*.\nconst X:u64=u64::MAX;\n",
    );
    writeln!(out, "pub static ENGINES: &[&str] = &{engines:?};")?;
    writeln!(out, "pub static MODULES: &[&str] = &{modules:#?};")?;
    matrix(&mut out, "SYNTAX", &plugins, &syntax, &engines)?;
    matrix(&mut out, "POLYFILLS", &modules, &api, &engines)?;
    let hash = Sha256::digest(out.as_bytes());
    writeln!(
        out,
        "pub const DATA_HASH:u64={};",
        u64::from_le_bytes(hash[..8].try_into()?)
    )?;
    Ok(out)
}

fn main() -> Result<()> {
    let mut args = env::args().skip(1);
    if args.next().as_deref() != Some("update-browserslist") {
        return Err("expected update-browserslist [--from node_modules] [--check]".into());
    }
    let mut check = false;
    let mut local = None;
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--check" => check = true,
            "--from" => {
                local = Some(PathBuf::from(
                    args.next().ok_or("missing node_modules path")?,
                ))
            }
            _ => return Err(format!("unknown option {arg}").into()),
        }
    }
    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let cache = root.join("../../.tmp/browserslist");
    fs::create_dir_all(&cache)?;
    let sources: Value = serde_json::from_str(include_str!("../data/sources.json"))?;
    let load = |name: &str| package(name, &sources[name], local.as_deref(), &cache);
    let babel = load("@babel/compat-data")?;
    let core = load("core-js-compat")?;
    let output = generate(&babel, &core)?;
    for (file, bytes) in [
        ("src/generated.rs", output.as_bytes()),
        ("data/LICENSE-compat-data", &babel["LICENSE"]),
        ("data/LICENSE-core-js-compat", &core["LICENSE"]),
    ] {
        let path = root.join(file);
        if fs::read(&path).ok().as_deref() != Some(bytes) {
            if check {
                return Err(format!("stale {file}").into());
            }
            println!("updated {file}");
            fs::write(path, bytes)?;
        }
    }
    Ok(())
}
