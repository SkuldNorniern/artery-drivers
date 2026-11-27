#![allow(clippy::unwrap_used)]

use std::env::temp_dir;
use std::fs;
use std::path::{Path, PathBuf};
use std::process;

use artery_update::client::Trust;
use artery_update::metadata::{Root, parse_envelope};
use drivercat::catalog::{CATALOG, load, render};
use drivercat::check::problems;
use drivercat::index::{Sources, publish};
use serum_feed::verify::{Files, refresh};
use serum_package::manifest::Kind;

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

struct Scratch(PathBuf);

impl Scratch {
    fn new(tag: &str) -> Scratch {
        let dir = temp_dir().join(format!("drivercat-{tag}-{}", process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    fn driver(&self, folder: &str, class: &str, grants: &str, id: &str) {
        self.with_role(folder, class, grants, id, "ethernet", "ethernet");
    }

    fn with_role(
        &self,
        folder: &str,
        class: &str,
        grants: &str,
        id: &str,
        declared: &str,
        manifest: &str,
    ) {
        let dir = self.0.join(folder).join("nicd");
        fs::create_dir_all(dir.join("manifests")).unwrap();
        fs::write(
            dir.join("driver.toml"),
            format!(
                "name = \"nicd\"\nclass = \"{class}\"\nrole = \"{declared}\"\narch = [\"x86_64\"]\ninterface = \"nicport\"\nmatch = [\"pci:{id}\"]\ngrants = [{grants}]\nfirmware = []\n"
            ),
        )
        .unwrap();
        fs::write(
            dir.join("Cargo.toml"),
            "[package]\nname = \"nicd\"\nversion = \"0.2.0\"\n",
        )
        .unwrap();
        fs::write(
            dir.join("manifests/nicd.manifest"),
            format!("role {manifest}\nrequired console console write\nrequired pci-function pci-function read,write pci=8086:100e\n"),
        )
        .unwrap();
        fs::write(self.0.join("Cargo.toml"), "members = [\"net/*\"]\n").unwrap();
        let drivers = load(&self.0).unwrap();
        fs::write(self.0.join(CATALOG), render(&drivers)).unwrap();
    }

    fn problems(&self) -> Vec<String> {
        problems(&self.0).unwrap()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

const GRANTS: &str = "\"console\", \"pci-function\"";

#[test]
fn every_driver_folder_equals_its_class() {
    let drivers = load(&repo()).unwrap();
    assert!(!drivers.is_empty());
    for driver in drivers {
        assert_eq!(
            driver.folder.as_deref(),
            Some(driver.spec.class.as_str()),
            "{}",
            driver.name
        );
    }
}

#[test]
fn committed_tree_agrees_with_manifests_and_catalogue() {
    assert_eq!(problems(&repo()).unwrap(), Vec::<String>::new());
}

#[test]
fn consistent_driver_has_no_problems() {
    let scratch = Scratch::new("ok");
    scratch.driver("net", "net", GRANTS, "8086:100e");
    assert_eq!(scratch.problems(), Vec::<String>::new());
}

#[test]
fn driver_in_a_folder_other_than_its_class_is_reported() {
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
fn stale_catalogue_is_reported() {
    let scratch = Scratch::new("stale");
    scratch.driver("net", "net", GRANTS, "8086:100e");
    fs::write(scratch.0.join(CATALOG), "").unwrap();
    assert!(scratch.problems().iter().any(|p| p.contains(CATALOG)));
}

#[test]
fn folder_missing_from_workspace_members_is_reported() {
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
fn a_folder_listed_by_its_driver_suffix_is_a_workspace_member_for_names_ending_in_d() {
    let scratch = Scratch::new("suffix");
    scratch.driver("net", "net", GRANTS, "8086:100e");
    fs::write(scratch.0.join("Cargo.toml"), "members = [\"net/*d\"]\n").unwrap();
    assert!(scratch.problems().is_empty());
}

#[test]
fn published_index_pins_every_driver_to_artery_arch_and_abi() {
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
