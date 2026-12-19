use std::collections::BTreeMap;
use std::env;
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::Command;

const YARN_INSTALL_HINT: &str = "run `yarn install --immutable --check-cache` from the Wake workspace root; build.rs never downloads JavaScript packages";

struct PackageSpec {
    name: &'static str,
    version: &'static str,
    embedded_roots: &'static [(&'static str, &'static str)],
}

const PACKAGES: &[PackageSpec] = &[
    PackageSpec {
        name: "happy-dom",
        version: "21.0.4",
        embedded_roots: &[("lib", "lib")],
    },
    PackageSpec {
        name: "entities",
        version: "7.0.1",
        embedded_roots: &[("dist/esm", "npm/entities/dist/esm")],
    },
    PackageSpec {
        name: "whatwg-mimetype",
        version: "3.0.0",
        embedded_roots: &[("lib", "npm/whatwg-mimetype/lib")],
    },
    PackageSpec {
        name: "buffer-image-size",
        version: "0.6.4",
        embedded_roots: &[("lib", "npm/buffer-image-size/lib")],
    },
    // Happy DOM imports `ws`, but Wake's trusted-test network policy denies WebSocket creation
    // through a first-party adapter. We still validate the npm dependency selected by the lockfile
    // so dependency drift cannot silently change the embedded substrate.
    PackageSpec {
        name: "ws",
        version: "8.23.2",
        embedded_roots: &[],
    },
];

fn main() {
    if let Err(message) = generate() {
        panic!("{message}");
    }
}

fn generate() -> Result<(), String> {
    let manifest = PathBuf::from(
        env::var_os("CARGO_MANIFEST_DIR")
            .ok_or_else(|| "missing CARGO_MANIFEST_DIR".to_string())?,
    );
    let workspace = manifest.parent().and_then(Path::parent).ok_or_else(|| {
        format!(
            "could not locate the Wake workspace above {}",
            manifest.display()
        )
    })?;
    let package_roots = resolve_package_roots(workspace)?;
    let mut files = BTreeMap::new();

    for package in PACKAGES {
        let root = package_roots.get(package.name).ok_or_else(|| {
            format!(
                "PnP helper did not return {}@{}; {YARN_INSTALL_HINT}",
                package.name, package.version
            )
        })?;
        validate_package(root, package)?;
        for (relative_root, key_prefix) in package.embedded_roots {
            let source_root = root.join(relative_root);
            println!("cargo:rerun-if-changed={}", source_root.display());
            collect_javascript(
                &source_root,
                &source_root,
                Path::new(key_prefix),
                &mut files,
            )?;
        }
    }

    let wake_runtime = manifest.join("runtime/happy-dom");
    println!("cargo:rerun-if-changed={}", wake_runtime.display());
    collect_javascript(&wake_runtime, &wake_runtime, Path::new(""), &mut files)?;

    let dir = PathBuf::from(env::var_os("OUT_DIR").ok_or("missing Cargo OUT_DIR")?);
    let mut packed = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    let mut generated = format!("static FILES: [EmbeddedFile; {}] = [\n", files.len());
    let mut originals = String::from("#[cfg(test)] static ORIGINALS: &[(&str, &str)] = &[\n");
    let mut offset = 0;
    for (key, source) in files {
        let text = fs::read_to_string(&source)
            .map_err(|error| format!("could not read {}: {error}", source.display()))?;
        packed
            .write_all(text.as_bytes())
            .map_err(|error| error.to_string())?;
        let end = offset + text.len();
        generated.push_str(&format!("EmbeddedFile::new({key:?}, {offset}, {end}),\n"));
        originals.push_str(&format!("({key:?}, include_str!({source:?})),\n"));
        offset = end;
    }
    generated.push_str(&format!(
        "];\nconst RAW_LEN: usize = {offset};\n{originals}];\n"
    ));
    let archive = dir.join("wake_happy_dom.zlib");
    fs::write(
        &archive,
        packed.finish().map_err(|error| error.to_string())?,
    )
    .map_err(|error| format!("could not write {}: {error}", archive.display()))?;
    let output = dir.join("wake_happy_dom_sources.rs");
    fs::write(&output, generated)
        .map_err(|error| format!("could not write {}: {error}", output.display()))?;
    Ok(())
}

fn resolve_package_roots(workspace: &Path) -> Result<BTreeMap<String, PathBuf>, String> {
    let helper = workspace.join("scripts/build/resolve-embedded-packages.mjs");
    println!("cargo:rerun-if-changed={}", helper.display());
    println!(
        "cargo:rerun-if-changed={}",
        workspace.join(".pnp.cjs").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        workspace.join(".pnp.data.json").display()
    );
    println!(
        "cargo:rerun-if-changed={}",
        workspace.join("yarn.lock").display()
    );
    let node = env::var_os("NODE").unwrap_or_else(|| "node".into());
    let mut command = Command::new(node);
    command.arg(&helper);
    for package in PACKAGES {
        command.arg(package.name).arg(package.version);
    }
    let output = command.output().map_err(|error| {
        format!(
            "could not run PnP package helper {} ({error}); {YARN_INSTALL_HINT}",
            helper.display()
        )
    })?;
    if !output.status.success() {
        return Err(format!(
            "PnP package helper failed: {}; {YARN_INSTALL_HINT}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    let stdout = String::from_utf8(output.stdout)
        .map_err(|error| format!("PnP package helper emitted invalid UTF-8: {error}"))?;
    let mut roots = BTreeMap::new();
    for line in stdout.lines() {
        let (name, root) = line
            .split_once('\t')
            .ok_or_else(|| format!("invalid PnP package helper output: {line:?}"))?;
        roots.insert(name.to_string(), PathBuf::from(root));
    }
    Ok(roots)
}

fn validate_package(root: &Path, expected: &PackageSpec) -> Result<(), String> {
    let metadata_path = root.join("package.json");
    println!("cargo:rerun-if-changed={}", metadata_path.display());
    let metadata = fs::read_to_string(&metadata_path).map_err(|error| {
        format!(
            "Wake requires Yarn PnP package {}@{} at {} ({error}); {YARN_INSTALL_HINT}",
            expected.name,
            expected.version,
            metadata_path.display()
        )
    })?;
    let name = json_string_field(&metadata, "name").ok_or_else(|| {
        format!(
            "{} does not contain a string `name`; {YARN_INSTALL_HINT}",
            metadata_path.display()
        )
    })?;
    let version = json_string_field(&metadata, "version").ok_or_else(|| {
        format!(
            "{} does not contain a string `version`; {YARN_INSTALL_HINT}",
            metadata_path.display()
        )
    })?;
    if name != expected.name || version != expected.version {
        return Err(format!(
            "Wake expected Yarn PnP package {}@{} at {}, found {name}@{version}; {YARN_INSTALL_HINT}",
            expected.name,
            expected.version,
            metadata_path.display()
        ));
    }
    Ok(())
}

fn json_string_field(source: &str, field: &str) -> Option<String> {
    let needle = format!("\"{field}\"");
    let after_name = source.split_once(&needle)?.1.trim_start();
    let value = after_name
        .strip_prefix(':')?
        .trim_start()
        .strip_prefix('"')?;
    let mut output = String::new();
    let mut escaped = false;
    for character in value.chars() {
        if escaped {
            output.push(match character {
                '"' => '"',
                '\\' => '\\',
                '/' => '/',
                'b' => '\u{0008}',
                'f' => '\u{000c}',
                'n' => '\n',
                'r' => '\r',
                't' => '\t',
                _ => return None,
            });
            escaped = false;
        } else if character == '\\' {
            escaped = true;
        } else if character == '"' {
            return Some(output);
        } else {
            output.push(character);
        }
    }
    None
}

fn collect_javascript(
    root: &Path,
    directory: &Path,
    key_prefix: &Path,
    files: &mut BTreeMap<String, PathBuf>,
) -> Result<(), String> {
    let entries = fs::read_dir(directory).map_err(|error| {
        format!(
            "could not read JavaScript package directory {} ({error}); {YARN_INSTALL_HINT}",
            directory.display()
        )
    })?;
    for entry in entries {
        let entry = entry.map_err(|error| {
            format!(
                "could not read an entry beneath {}: {error}",
                directory.display()
            )
        })?;
        let path = entry.path();
        if path.is_dir() {
            collect_javascript(root, &path, key_prefix, files)?;
        } else if matches!(
            path.extension().and_then(|value| value.to_str()),
            Some("js" | "mjs" | "cjs")
        ) {
            let relative = path.strip_prefix(root).map_err(|error| {
                format!("{} escaped {}: {error}", path.display(), root.display())
            })?;
            let key = key_prefix
                .join(relative)
                .to_string_lossy()
                .replace('\\', "/");
            if let Some(previous) = files.insert(key.clone(), path.clone()) {
                return Err(format!(
                    "embedded JavaScript key {} is provided by both {} and {}",
                    key,
                    previous.display(),
                    path.display()
                ));
            }
        }
    }
    Ok(())
}
