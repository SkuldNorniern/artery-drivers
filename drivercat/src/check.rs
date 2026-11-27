use std::collections::BTreeSet;
use std::fs;
use std::path::Path;

use artery_abi::driver_role::driver_role_of_name;

use crate::catalog::{ARCHES, CATALOG, CLASSES, Driver, load, render};

pub struct Needs {
    pub names: BTreeSet<String>,
    pub devices: BTreeSet<String>,
    pub role: Option<String>,
}

pub fn needs_of(manifest: &str) -> Needs {
    let mut needs = Needs {
        names: BTreeSet::new(),
        devices: BTreeSet::new(),
        role: None,
    };
    for line in manifest.lines() {
        let line = line.split('#').next().unwrap_or("");
        let mut fields = line.split_whitespace();
        match fields.next() {
            Some("role") => {
                needs.role = fields.next().map(String::from);
                continue;
            }
            Some("required" | "optional") => {}
            _ => continue,
        }
        needs.names.extend(fields.next().map(String::from));
        needs.devices.extend(fields.filter_map(|field| {
            field
                .strip_prefix("pci=")
                .map(|id| format!("pci:{id}"))
                .or_else(|| field.strip_prefix("usb=").map(|id| format!("usb:{id}")))
        }));
    }
    needs
}

fn disagreement(driver: &Driver, problems: &mut Vec<String>) {
    let name = &driver.name;
    let path = driver
        .dir
        .join("manifests")
        .join(format!("{name}.manifest"));
    let Ok(text) = fs::read_to_string(&path) else {
        problems.push(format!("{name}: no manifest at {}", path.display()));
        return;
    };
    let needs = needs_of(&text);
    let grants: BTreeSet<String> = driver.spec.grants.iter().cloned().collect();
    let devices: BTreeSet<String> = driver.spec.matches.iter().cloned().collect();
    if grants != needs.names {
        problems.push(format!(
            "{name}: grants {grants:?} differ from manifest entries {:?}",
            needs.names
        ));
    }
    if needs.role.as_deref() != Some(driver.spec.role.as_str()) {
        problems.push(format!(
            "{name}: role {:?} differs from manifest role {:?}",
            driver.spec.role, needs.role
        ));
    }
    if devices != needs.devices {
        problems.push(format!(
            "{name}: match {devices:?} differs from manifest pci selectors {:?}",
            needs.devices
        ));
    }
}

fn placement(driver: &Driver, members: &str, problems: &mut Vec<String>) {
    let name = &driver.name;
    if !CLASSES.contains(&driver.spec.class.as_str()) {
        problems.push(format!("{name}: unknown class {}", driver.spec.class));
    }
    if driver_role_of_name(&driver.spec.role).is_none() {
        problems.push(format!("{name}: unknown role {}", driver.spec.role));
    }
    match &driver.folder {
        None => problems.push(format!("{name}: sits outside a class folder")),
        Some(folder) if *folder != driver.spec.class => problems.push(format!(
            "{name}: sits in {folder}/ but its class is {}",
            driver.spec.class
        )),
        Some(folder) => {
            let by_suffix =
                driver.name.ends_with('d') && members.contains(&format!("\"{folder}/*d\""));
            let covered = [format!("\"{folder}/*\""), format!("\"{}\"", driver.path())];
            if !by_suffix && !covered.iter().any(|entry| members.contains(entry)) {
                problems.push(format!("{name}: {folder}/ is not a workspace member"));
            }
        }
    }
    if driver.dir.file_name().and_then(|dir| dir.to_str()) != Some(name) {
        problems.push(format!("{name}: directory name differs from driver name"));
    }
    if driver.arch.is_empty()
        || !driver
            .arch
            .iter()
            .all(|arch| ARCHES.contains(&arch.as_str()))
    {
        problems.push(format!(
            "{name}: arch must be a non-empty subset of {ARCHES:?}"
        ));
    }
}

pub fn problems(root: &Path) -> Result<Vec<String>, String> {
    let drivers = load(root)?;
    let members = fs::read_to_string(root.join("Cargo.toml")).map_err(|error| error.to_string())?;
    let mut problems = Vec::new();
    for driver in &drivers {
        placement(driver, &members, &mut problems);
        disagreement(driver, &mut problems);
    }
    let names: BTreeSet<&str> = drivers.iter().map(|driver| driver.name.as_str()).collect();
    if names.len() != drivers.len() {
        problems.push(String::from("two drivers share a name"));
    }
    if fs::read_to_string(root.join(CATALOG)).ok().as_deref() != Some(render(&drivers).as_str()) {
        problems.push(format!("{CATALOG} is out of date, run drivercat catalog"));
    }
    Ok(problems)
}
