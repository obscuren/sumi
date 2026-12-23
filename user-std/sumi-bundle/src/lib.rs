#![cfg_attr(target_os = "sumi", feature(sumi_ext))]
//! Sumi App Bundle schema. Parsing a manifest confers no authority.
//! Paths are lexical candidates. The object provider must also confine
//! traversal to a verified directory and reject links and special files.
pub mod catalogue;
pub mod code;
#[cfg(target_os = "sumi")]
pub mod guest;
pub mod installation;
pub mod types;
use serde::Deserialize;
use std::collections::{BTreeMap, BTreeSet};
pub const MAX_SOURCE: usize = 64 * 1024;
pub const MAX_ITEMS: usize = 64;
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Error {
    Limit,
    Invalid(&'static str),
    Unsupported(String),
    Ambiguous,
    Missing,
    Changed,
    Unavailable,
}
pub type Result<T> = std::result::Result<T, Error>;
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub application: Application,
    #[serde(default)]
    pub lifecycle: Lifecycle,
    #[serde(default)]
    pub files: Files,
    #[serde(default)]
    pub permissions: Permissions,
    #[serde(default)]
    pub actions: BTreeMap<String, Action>,
    /// File types the app defines. They give it no access to anything.
    #[serde(default)]
    pub types: BTreeMap<String, types::TypeDef>,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Application {
    #[serde(default = "schema")]
    pub schema: u16,
    pub id: String,
    pub name: String,
    pub version: String,
    pub executable: String,
    pub icon: Option<String>,
    pub category: Option<String>,
}
fn schema() -> u16 {
    1
}
#[derive(Clone, Debug, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Lifecycle {
    pub single_instance: bool,
    pub background: bool,
    /// Allow a fresh, payload-free launch at the saved placement when
    /// the authenticated user also opts into session reopening.
    pub restore_geometry: bool,
    /// Revalidate one private document in the restored installation.
    pub restore_documents: bool,
}
impl Default for Lifecycle {
    fn default() -> Self {
        Self {
            single_instance: true,
            background: false,
            restore_geometry: false,
            restore_documents: false,
        }
    }
}
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Files {
    pub accepts: Vec<String>,
}
#[derive(Clone, Debug, Default, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Permissions {
    pub essential: BTreeMap<String, String>,
    pub optional: BTreeMap<String, String>,
}
#[derive(Clone, Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Action {
    pub description: String,
    #[serde(default)]
    pub arguments: Vec<ValueType>,
    #[serde(default)]
    pub result: ValueType,
    #[serde(default)]
    pub caller: Caller,
}
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum Caller {
    #[default]
    Private,
    User,
    Public,
}
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum ValueType {
    #[default]
    Unit,
    Boolean,
    Integer,
    String,
    Document,
}
fn safe(s: &str, n: usize) -> bool {
    !s.trim().is_empty()&&s.len()<=n&&!s.chars().any(|c|c.is_control()||matches!(c,'\u{061c}'|'\u{200e}'|'\u{200f}'|'\u{2028}'..='\u{202e}'|'\u{2066}'..='\u{2069}'|'\u{feff}'))
}
fn token(s: &str) -> bool {
    s.len() <= 63
        && s.starts_with(|c: char| c.is_ascii_lowercase())
        && s.bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        && !s.ends_with('-')
}
pub fn relative_path(s: &str) -> bool {
    safe(s, 512)
        && !s.contains('\\')
        && s.split('/')
            .all(|c| !matches!(c, "" | "." | "..") && c.len() <= 255)
}
fn mime(s: &str) -> bool {
    s.len() <= 128
        && s.split_once('/').is_some_and(|(a, b)| {
            [a, b].iter().all(|v| {
                !v.is_empty()
                    && v.bytes().all(|b| {
                        b.is_ascii_lowercase() || b.is_ascii_digit() || b".+-_".contains(&b)
                    })
            })
        })
}
impl Manifest {
    pub fn parse(bytes: &[u8]) -> Result<Self> {
        if bytes.len() > MAX_SOURCE {
            return Err(Error::Limit);
        }
        let text = std::str::from_utf8(bytes).map_err(|_| Error::Invalid("UTF-8"))?;
        let m: Self = toml::from_str(text).map_err(|_| Error::Invalid("app.toml"))?;
        m.validate()?;
        Ok(m)
    }
    fn validate(&self) -> Result<()> {
        let a = &self.application;
        if a.schema != 1 {
            return Err(Error::Invalid("schema"));
        }
        if a.id.len() > 128 || !a.id.contains('.') || !a.id.split('.').all(token) {
            return Err(Error::Invalid("application.id"));
        }
        if !safe(&a.name, 128)
            || !safe(&a.version, 128)
            || a.category.as_ref().is_some_and(|v| !safe(v, 128))
        {
            return Err(Error::Invalid("application metadata"));
        }
        if !a.executable.starts_with("bin/") || !relative_path(&a.executable) {
            return Err(Error::Invalid("executable"));
        }
        if a.icon.as_ref().is_some_and(|v| {
            !relative_path(v) || v.starts_with("bin/") || v.starts_with("lib/") || v == "app.toml"
        }) {
            return Err(Error::Invalid("icon"));
        }
        if self.lifecycle.restore_documents
            && (!self.lifecycle.restore_geometry
                || !self.lifecycle.single_instance
                || self.files.accepts.is_empty())
        {
            return Err(Error::Invalid("lifecycle.restore_documents"));
        }
        let p = &self.permissions;
        if self.actions.len() > MAX_ITEMS
            || p.essential.len() + p.optional.len() > MAX_ITEMS
            || self.files.accepts.len() > MAX_ITEMS
            || self.types.len() > MAX_ITEMS
        {
            return Err(Error::Limit);
        }
        let mut unique = BTreeSet::new();
        for t in &self.files.accepts {
            if !mime(t) || !unique.insert(t) {
                return Err(Error::Invalid("files.accepts"));
            }
        }
        if p.essential.keys().any(|k| p.optional.contains_key(k)) {
            return Err(Error::Invalid("duplicate permission"));
        }
        for (key, value) in p.essential.iter().chain(&p.optional) {
            if !token(key) || !safe(value, 512) {
                return Err(Error::Invalid("permission"));
            }
        }
        for (name, action) in &self.actions {
            // `quit` and `activate` are what every app already does.
            if !token(name)
                || matches!(name.as_str(), "quit" | "activate")
                || !safe(&action.description, 512)
                || action.arguments.len() > 16
                || action.arguments.contains(&ValueType::Unit)
            {
                return Err(Error::Invalid("action"));
            }
        }
        types::validate(&self.types)
    }
    /// Return optional capabilities the broker understands. An essential
    /// capability that the broker lacks prevents even a partial start.
    pub fn supported(&self, available: &[&str]) -> Result<Vec<&str>> {
        for k in self.permissions.essential.keys() {
            if !available.contains(&k.as_str()) {
                return Err(Error::Unsupported(k.clone()));
            }
        }
        Ok(self
            .permissions
            .optional
            .keys()
            .map(String::as_str)
            .filter(|k| available.contains(k))
            .collect())
    }
}
#[cfg(test)]
mod tests;
