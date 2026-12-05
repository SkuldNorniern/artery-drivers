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

#[cfg(test)]
mod tests {
    use std::fs;

    use artery_update::client::Trust;
    use artery_update::metadata::{Root, parse_envelope};
    use serum_feed::verify::{Files, refresh};
    use serum_package::manifest::Kind;

    use super::{Sources, publish};
    use crate::catalog::load;
    use crate::scratch::{GRANTS, Scratch};

    #[test]
    fn a_published_index_lists_a_driver_for_artery_on_its_arch_and_abi_and_is_verifiable_from_its_root()
     {
        let scratch = Scratch::new("index");
        scratch.driver("net", "net", GRANTS, "8086:100e");
        let bin = scratch.0.join("bin/x86_64");
        fs::create_dir_all(&bin).unwrap();
        fs::write(bin.join("nicd"), b"binary").unwrap();
        let out = scratch.0.join("out");
        let drivers = load(&scratch.0).unwrap();
        publish(
            &drivers,
            &Sources {
                binaries: &scratch.0.join("bin"),
                archives: &out.join("archives"),
                index: &out.join("index"),
                url_base: "https://example.invalid/drivers",
                abi: "artery-1",
            },
        )
        .unwrap();
        let read = |path: &str| fs::read(out.join("index").join(path)).unwrap();
        let root = Root::parse(&parse_envelope(&read("root.json")).unwrap().signed).unwrap();
        let names = ["drivers/artery-x86_64", "drivers/artery-aarch64"];
        let bodies: Vec<Vec<u8>> = names
            .iter()
            .map(|name| read(&format!("targets/{name}.json")))
            .collect();
        let lists: Vec<(&str, &[u8])> = names
            .iter()
            .zip(&bodies)
            .map(|(name, bytes)| (*name, bytes.as_slice()))
            .collect();
        let parsed = refresh(
            &mut Trust::new(root),
            &Files {
                newer_roots: &[],
                timestamp: &read("timestamp.json"),
                snapshot: &read("snapshot.json"),
                lists: &lists,
            },
            &names,
            1_800_000_000,
        )
        .unwrap();
        let entry = &parsed[0].entries[0].entry;
        assert_eq!(
            (entry.os.as_str(), entry.arch.as_str(), entry.abi.as_str()),
            ("artery", "x86_64", "artery-1")
        );
        assert_eq!(entry.kind, Kind::Driver);
        assert_eq!(entry.version, "0.2.0");
        assert_eq!(entry.matches, ["pci:8086:100e"]);
        assert!(parsed[1].entries.is_empty());
    }
}
