# artery-drivers

Drivers for Artery that run in ring 3, outside the kernel.

network, storage, input and audio live here. VM devices too (vmxnet3, pvscsi, virtio).
display and GPU drivers are in artery-graphics.

each driver is one package with a `driver.toml` that says which devices it matches,
what hardware it needs (device, DMA, IRQ, firmware) and which driver interface version it speaks.
the supervisor only hands a driver what its manifest asks for.

the driver ABI and the port libraries (nicport, blockport) live in the Artery repo and are tagged by version.

## drivers

- `e1000d`: Intel 82540EM, network
- `vmxnet3d`: VMware vmxnet3, network
- `virtioblkd`: virtio block, storage
- `pvscsid`: VMware PVSCSI, storage

## layout

flat workspace, one package per driver. the package name is the binary name.

```
e1000d/
  Cargo.toml
  driver.toml
  build.rs
  manifests/e1000d.manifest
  src/
```

the manifest is the format Artery already uses. the kernel enforces it, nothing else does.

## driver.toml

```
name = "e1000d"
class = "network"
interface = "nicport"
interface_version = 1
match = ["pci:8086:100e"]
grants = ["console", "pci-function", "service-control"]
firmware = []
```

- `class`: network, storage, input or audio
- `interface`: the port library the driver speaks, nicport or blockport
- `interface_version`: the version that port reports. leave it out if the port has none
- `match`: device ids, `pci:vendor:device`
- `grants`: names of the manifest entries the driver needs
- `firmware`: serum packages it needs. empty if none

nothing reads this file yet. keep `match` and `grants` in step with the manifest by hand.

## building

the drivers depend on Artery by path, so check out Artery next to this repo:

```
Artery/
artery-drivers/
```

Artery's `isobuild.sh` finds `../artery-drivers` and packs every driver into the image.
run `cargo fmt`, `clippy` and `test` here as usual, they work on the host.

## releases

the path deps all sit in `[workspace.dependencies]` in the root `Cargo.toml`.
for a release, swap each one for a git dep on the Artery repo at an ABI tag:

```
artery-abi = { git = "<artery remote>", tag = "abi-v1" }
```

a driver builds against the tag it names. a tag moves only when the driver ABI or a port library breaks.

licensed under MPL-2.0.
