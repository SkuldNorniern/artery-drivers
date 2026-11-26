use std::fs;
use std::path::Path;

use serum_feed::list::Entry;
use serum_feed::publish::{ListSpec, entry_of, feed, test_keys};
use serum_package::archive::{Content, build};
use serum_package::manifest::{ARTERY_OS, Kind, Manifest};
use serum_package::{digest, hex};

use crate::catalog::{ARCHES, Driver};

pub const ISSUED: u64 = 1_700_000_000;
pub const EXPIRES: u64 = 4_000_000_000;

pub struct Sources<'a> {
    pub binaries: &'a Path,
    pub archives: &'a Path,
    pub index: &'a Path,
    pub url_base: &'a str,
    pub abi: &'a str,
}

fn entries(drivers: &[Driver], arch: &str, from: &Sources<'_>) -> Result<Vec<Entry>, String> {
    let mut entries = Vec::new();
    for driver in drivers
        .iter()
        .filter(|driver| driver.arch.iter().any(|a| a == arch))
    {
        let name = &driver.name;
        let binary = from.binaries.join(arch).join(name);
        let bytes = fs::read(&binary).map_err(|error| format!("{}: {error}", binary.display()))?;
        let manifest = Manifest {
            name: name.clone(),
            version: driver.version.clone(),
            os: String::from(ARTERY_OS),
            arch: String::from(arch),
            abi: String::from(from.abi),
            kind: Kind::Driver,
            depends: driver.spec.firmware.clone(),
            driver: Some(driver.spec.clone()),
            fetch: None,
            files: Vec::new(),
        };
        let file = [Content {
            path: &format!("bin/{name}"),
            exec: true,
            bytes: &bytes,
        }];
        let archive = build(manifest, &file).map_err(|error| format!("{name}: {error:?}"))?;
        let archive_name = format!("{name}-{}-{arch}.serum", driver.version);
        fs::write(from.archives.join(&archive_name), &archive)
            .map_err(|error| error.to_string())?;
        let url = format!("{}/{archive_name}", from.url_base.trim_end_matches('/'));
        entries.push(entry_of(&archive, &url).map_err(|error| format!("{name}: {error:?}"))?);
    }
    Ok(entries)
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|error| error.to_string())?;
    }
    fs::write(path, bytes).map_err(|error| format!("{}: {error}", path.display()))
}

pub fn publish(drivers: &[Driver], from: &Sources<'_>) -> Result<String, String> {
    fs::create_dir_all(from.archives).map_err(|error| error.to_string())?;
    let per_arch: Vec<(String, Vec<Entry>)> = ARCHES
        .iter()
        .map(|arch| {
            Ok((
                format!("drivers/artery-{arch}"),
                entries(drivers, arch, from)?,
            ))
        })
        .collect::<Result<_, String>>()?;
    let mut specs: Vec<ListSpec<'_>> = vec![ListSpec {
        name: "packages",
        version: 1,
        delegations: &[],
        entries: &[],
    }];
    specs.extend(per_arch.iter().map(|(name, entries)| ListSpec {
        name,
        version: 1,
        delegations: &[],
        entries,
    }));
    specs.push(ListSpec {
        name: "firmware/artery",
        version: 1,
        delegations: &[],
        entries: &[],
    });
    let signed = feed(&test_keys(), 1, ISSUED, EXPIRES, &specs);
    write(&from.index.join("root.json"), &signed.root)?;
    write(&from.index.join("timestamp.json"), &signed.timestamp)?;
    write(&from.index.join("snapshot.json"), &signed.snapshot)?;
    for (name, bytes) in &signed.lists {
        write(&from.index.join(format!("targets/{name}.json")), bytes)?;
    }
    Ok(hex(&digest(&signed.root)))
}
