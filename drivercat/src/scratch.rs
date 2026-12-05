use std::env::temp_dir;
use std::fs;
use std::path::PathBuf;
use std::process;

use crate::catalog::{CATALOG, load, render};
use crate::check::problems;

pub(crate) struct Scratch(pub(crate) PathBuf);

impl Scratch {
    pub(crate) fn new(tag: &str) -> Scratch {
        let dir = temp_dir().join(format!("drivercat-{tag}-{}", process::id()));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        Scratch(dir)
    }

    pub(crate) fn driver(&self, folder: &str, class: &str, grants: &str, id: &str) {
        self.with_role(folder, class, grants, id, "ethernet", "ethernet");
    }

    pub(crate) fn with_role(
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

    pub(crate) fn problems(&self) -> Vec<String> {
        problems(&self.0).unwrap()
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

pub(crate) const GRANTS: &str = "\"console\", \"pci-function\"";
