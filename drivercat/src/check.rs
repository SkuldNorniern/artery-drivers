use std::collections::BTreeSet;
use std::fs;
use std::path::{Path, PathBuf};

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
                .or_else(|| field.strip_prefix("dt=").map(|id| format!("dt:{id}")))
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

fn repo_root(root: &Path, repo: &str) -> PathBuf {
    if repo.is_empty() {
        root.to_path_buf()
    } else {
        root.join("..").join(repo)
    }
}

pub fn problems(root: &Path) -> Result<Vec<String>, String> {
    let drivers = load(root)?;
    let mut problems = Vec::new();
    for driver in &drivers {
        let repo = repo_root(root, &driver.repo);
        let members =
            fs::read_to_string(repo.join("Cargo.toml")).map_err(|error| error.to_string())?;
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

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::{Path, PathBuf};

    use std::collections::BTreeSet;

    use super::{needs_of, problems};
    use crate::catalog::CATALOG;
    use crate::scratch::{GRANTS, Scratch};

    fn repo() -> PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
    }

    #[test]
    fn the_committed_driver_tree_has_no_problems() {
        assert_eq!(problems(&repo()).unwrap(), Vec::<String>::new());
    }

    #[test]
    fn a_consistent_driver_is_reported_clean() {
        let scratch = Scratch::new("ok");
        scratch.driver("net", "net", GRANTS, "8086:100e");
        assert_eq!(scratch.problems(), Vec::<String>::new());
    }

    #[test]
    fn a_driver_in_a_folder_other_than_its_class_is_reported() {
        let scratch = Scratch::new("class");
        scratch.driver("net", "storage", GRANTS, "8086:100e");
        assert!(
            scratch
                .problems()
                .iter()
                .any(|p| p.contains("sits in net/"))
        );
    }

    #[test]
    fn driver_outside_every_class_folder_is_reported() {
        let scratch = Scratch::new("flat");
        scratch.driver("", "net", GRANTS, "8086:100e");
        assert!(
            scratch
                .problems()
                .iter()
                .any(|p| p.contains("outside a class folder"))
        );
    }

    #[test]
    fn grants_differing_from_the_manifest_are_reported() {
        let scratch = Scratch::new("grants");
        scratch.driver("net", "net", "\"console\", \"dma\"", "8086:100e");
        assert!(scratch.problems().iter().any(|p| p.contains("grants")));
    }

    #[test]
    fn a_device_tree_selector_is_a_match_id_like_a_pci_one() {
        let needs = needs_of(
            "role input\nrequired dt-irq-1 interrupt/dt wait dt=samsung,exynos9810-pinctrl@14050000 index=6\n",
        );
        assert_eq!(
            needs.devices,
            BTreeSet::from([String::from("dt:samsung,exynos9810-pinctrl@14050000")])
        );
    }

    #[test]
    fn match_id_differing_from_the_manifest_selector_is_reported() {
        let scratch = Scratch::new("match");
        scratch.driver("net", "net", GRANTS, "8086:100f");
        assert!(
            scratch
                .problems()
                .iter()
                .any(|p| p.contains("pci selectors"))
        );
    }

    #[test]
    fn a_role_the_abi_does_not_define_is_reported() {
        let scratch = Scratch::new("unknown-role");
        scratch.with_role("net", "net", GRANTS, "8086:100e", "radio", "radio");
        assert!(
            scratch
                .problems()
                .iter()
                .any(|p| p.contains("unknown role radio"))
        );
    }

    #[test]
    fn a_role_differing_from_the_manifest_is_reported() {
        let scratch = Scratch::new("role-differs");
        scratch.with_role("net", "net", GRANTS, "8086:100e", "ethernet", "wifi");
        assert!(
            scratch
                .problems()
                .iter()
                .any(|p| p.contains("differs from manifest role"))
        );
    }

    #[test]
    fn a_catalogue_that_differs_from_the_rendered_one_is_reported() {
        let scratch = Scratch::new("stale");
        scratch.driver("net", "net", GRANTS, "8086:100e");
        fs::write(scratch.0.join(CATALOG), "").unwrap();
        assert!(scratch.problems().iter().any(|p| p.contains(CATALOG)));
    }

    #[test]
    fn a_driver_folder_missing_from_workspace_members_is_reported() {
        let scratch = Scratch::new("members");
        scratch.driver("net", "net", GRANTS, "8086:100e");
        fs::write(scratch.0.join("Cargo.toml"), "members = []\n").unwrap();
        assert!(
            scratch
                .problems()
                .iter()
                .any(|p| p.contains("workspace member"))
        );
    }

    #[test]
    fn a_driver_folder_matched_by_a_d_suffix_member_glob_is_a_workspace_member() {
        let scratch = Scratch::new("suffix");
        scratch.driver("net", "net", GRANTS, "8086:100e");
        fs::write(scratch.0.join("Cargo.toml"), "members = [\"net/*d\"]\n").unwrap();
        assert!(scratch.problems().is_empty());
    }
}
