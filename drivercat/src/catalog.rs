use std::fs;
use std::path::{Path, PathBuf};

use serum_package::manifest::Driver as Spec;
use serum_package::toml::Table;

pub const CLASSES: [&str; 10] = [
    "net",
    "storage",
    "entropy",
    "input",
    "wifi",
    "audio",
    "display",
    "platform",
    "bluetooth",
    "power",
];
pub const ARCHES: [&str; 2] = ["x86_64", "aarch64"];
pub const CATALOG: &str = "catalog.toml";
/// Driver repositories listed in this repository's catalog, relative to its root. A repository that is
/// not checked out contributes no drivers. Each one's drivers are checked against its own workspace.
pub const SHARED_REPOS: [&str; 1] = ["../artery-graphics"];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Driver {
    pub name: String,
    /// The driver repository the driver lives in, empty for this one.
    pub repo: String,
    pub folder: Option<String>,
    pub dir: PathBuf,
    pub version: String,
    pub arch: Vec<String>,
    pub spec: Spec,
}

impl Driver {
    pub fn path(&self) -> String {
        match &self.folder {
            Some(folder) => format!("{folder}/{}", self.name),
            None => self.name.clone(),
        }
    }
}

fn subdirs(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let entries = fs::read_dir(dir).map_err(|error| format!("{}: {error}", dir.display()))?;
    let mut found: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|entry| entry.path())
        .filter(|path| path.is_dir())
        .filter(|path| {
            path.file_name()
                .and_then(|name| name.to_str())
                .is_some_and(|name| {
                    !name.starts_with('.') && name != "target" && name != "drivercat"
                })
        })
        .collect();
    found.sort();
    Ok(found)
}

fn package_version(dir: &Path) -> Result<String, String> {
    let path = dir.join("Cargo.toml");
    let text = fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    text.lines()
        .skip_while(|line| line.trim() != "[package]")
        .skip(1)
        .take_while(|line| !line.trim_start().starts_with('['))
        .find_map(|line| {
            let (key, value) = line.split_once('=')?;
            (key.trim() == "version").then(|| value.trim().trim_matches('"').to_string())
        })
        .ok_or_else(|| format!("{}: no package version", path.display()))
}

fn read(dir: &Path, folder: Option<&str>, repo: &str) -> Result<Driver, String> {
    let path = dir.join("driver.toml");
    let text = fs::read_to_string(&path).map_err(|error| format!("{}: {error}", path.display()))?;
    let table =
        Table::parse(&text).map_err(|error| format!("{}: line {}", path.display(), error.line))?;
    let field = |key: &str| format!("{}: missing {key}", path.display());
    Ok(Driver {
        name: table.text("name").ok_or_else(|| field("name"))?.to_string(),
        repo: repo.to_string(),
        folder: folder.map(String::from),
        dir: dir.to_path_buf(),
        version: package_version(dir)?,
        arch: table.list("arch").ok_or_else(|| field("arch"))?.to_vec(),
        spec: Spec::from_toml(&text)
            .map_err(|_| format!("{}: not a driver manifest", path.display()))?,
    })
}

pub fn load(root: &Path) -> Result<Vec<Driver>, String> {
    let mut drivers = load_repo(root, "")?;
    for shared in SHARED_REPOS {
        let dir = root.join(shared);
        if !dir.is_dir() {
            continue;
        }
        let name = dir
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| format!("{}: no repository name", dir.display()))?
            .to_string();
        drivers.extend(load_repo(&dir, &name)?);
    }
    drivers.sort_by_key(Driver::path);
    Ok(drivers)
}

fn load_repo(root: &Path, repo: &str) -> Result<Vec<Driver>, String> {
    let mut drivers = Vec::new();
    for top in subdirs(root)? {
        if top.join("driver.toml").is_file() {
            drivers.push(read(&top, None, repo)?);
            continue;
        }
        let folder = top
            .file_name()
            .and_then(|name| name.to_str())
            .map(String::from);
        for dir in subdirs(&top)? {
            if dir.join("driver.toml").is_file() {
                drivers.push(read(&dir, folder.as_deref(), repo)?);
            }
        }
    }
    Ok(drivers)
}

fn list(items: &[String]) -> String {
    let quoted: Vec<String> = items.iter().map(|item| format!("\"{item}\"")).collect();
    format!("[{}]", quoted.join(", "))
}

pub fn render(drivers: &[Driver]) -> String {
    let mut out = String::new();
    for driver in drivers {
        let spec = &driver.spec;
        out.push_str(&format!(
            "[[driver]]\nname = \"{}\"\npath = \"{}\"\n",
            driver.name,
            driver.path(),
        ));
        if !driver.repo.is_empty() {
            out.push_str(&format!("repo = \"{}\"\n", driver.repo));
        }
        out.push_str(&format!(
            "version = \"{}\"\nclass = \"{}\"\nrole = \"{}\"\narch = {}\ninterface = \"{}\"\n",
            driver.version,
            spec.class,
            spec.role,
            list(&driver.arch),
            spec.interface,
        ));
        if let Some(version) = spec.interface_version {
            out.push_str(&format!("interface_version = {version}\n"));
        }
        out.push_str(&format!(
            "match = {}\ngrants = {}\nfirmware = {}\n\n",
            list(&spec.matches),
            list(&spec.grants),
            list(&spec.firmware),
        ));
    }
    out.truncate(out.trim_end().len());
    out.push('\n');
    out
}
