//! Factory execution payload of the Wake Federation manifest.
use std::collections::BTreeMap;

use crate::{Asset, ExposeKey, ExposeMode, PackageKey, ShadowMode};
use serde::{Deserialize, Serialize};

pub const SCHEMA: &str = "wake.component.v1";
pub const INSTANCE: &str = "@crab-dev/federation/instance";

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Publication {
    pub publisher: String,
    pub components: BTreeMap<ExposeKey, Component>,
    #[serde(default)]
    pub sharing: Sharing,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase", deny_unknown_fields)]
pub struct Sharing {
    pub automatic: bool,
    pub include: Vec<String>,
    pub private: Vec<String>,
}

impl Default for Sharing {
    fn default() -> Self {
        Self {
            automatic: true,
            include: Vec::new(),
            private: Vec::new(),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct HostSpec {
    pub host: Host,
    #[serde(default)]
    pub sharing: Sharing,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Host {
    pub entry: String,
    pub scope: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Component {
    pub path: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub load_group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub frequency: Option<u64>,
    pub api_major: u32,
    pub adapter: Adapter,
    #[serde(default)]
    pub props: Fields,
    #[serde(default)]
    pub events: Fields,
    #[serde(default)]
    pub slots: Vec<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Adapter {
    Lifecycle,
    CrabRealm,
}

pub type Fields = BTreeMap<String, Field>;

impl Component {
    pub fn valid_contract(&self) -> bool {
        fn fields_valid(fields: &Fields, depth: u8, events: bool) -> bool {
            depth <= 16
                && fields.iter().all(|(key, field)| {
                    let name = key.strip_suffix('?').unwrap_or(key);
                    if name != key && (events || fields.contains_key(name)) {
                        return false;
                    }
                    !name.starts_with("__")
                        && name
                            .starts_with(|c: char| c.is_ascii_alphabetic() || c == '_' || c == '$')
                        && name
                            .bytes()
                            .all(|b| b.is_ascii_alphanumeric() || b"_$-".contains(&b))
                        && match field {
                            Field::Primitive(_) => true,
                            Field::Choices(options) => !options.is_empty(),
                            Field::Record(children) => fields_valid(children, depth + 1, false),
                        }
                })
        }
        fields_valid(&self.props, 0, false)
            && fields_valid(&self.events, 0, true)
            && self.slots.iter().all(|s| !s.is_empty())
            && self
                .slots
                .iter()
                .collect::<std::collections::BTreeSet<_>>()
                .len()
                == self.slots.len()
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Field {
    Primitive(Primitive),
    Choices(Vec<String>),
    Record(Fields),
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Primitive {
    Number,
    String,
    Boolean,
    Null,
    Structured,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Contract {
    pub props: Fields,
    pub events: Fields,
    pub slots: Vec<String>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Descriptor {
    pub schema: String,
    pub component: String,
    pub publisher: String,
    pub api_major: u32,
    pub container: String,
    pub expose: ExposeKey,
    pub export: String,
    pub build_id: String,
    pub manifest: String,
    pub manifest_integrity: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Approval {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub descriptor: Option<String>,
    /// Exact manifest bytes authenticated by the descriptor, for small releases.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manifest: Option<String>,
    pub publisher: String,
    pub api_major: u32,
    pub container: String,
    pub build_id: String,
    pub integrity: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Manifest {
    pub execution: crate::Execution,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub packs: Vec<EntryPack>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub styles: BTreeMap<String, String>,
    pub schema_version: String,
    pub runtime_abi: String,
    pub publisher: String,
    pub name: String,
    pub build_id: String,
    pub exposes: BTreeMap<ExposeKey, Expose>,
    pub shared: BTreeMap<String, Share>,
}

/// Registration order in the combined entry script. Each member keeps its own module IDs.
#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EntryPack {
    pub members: Vec<ExposeKey>,
    pub script: Asset,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Expose {
    pub mode: ExposeMode,
    pub scope: String,
    pub shadow: ShadowMode,
    pub adapter: Adapter,
    pub contract: Contract,
    pub graph: Vec<Chunk>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Share {
    pub scope: String,
    pub package: PackageKey,
    pub required_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub group: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub member: Option<String>,
    /// Preserve the runtime proof even when no fallback assets may be emitted.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub requires: Vec<String>,
    pub fallback: Option<Vec<Chunk>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Chunk {
    /// Fetch hint only. Evaluation still requires the actual dynamic import.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parallel: Option<u32>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub intents: BTreeMap<String, u32>,
    pub script: Asset,
    pub css: Vec<Asset>,
    pub shared: Vec<String>,
    pub imports: Vec<u32>,
}
