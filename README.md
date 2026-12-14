# artery-drivers

Drivers for Artery that run in ring 3, outside the kernel.

network, storage, input, wifi and audio live here. VM devices too (vmxnet3, pvscsi, virtio).
display and GPU drivers are in artery-graphics.

each driver is one package with a `driver.toml` that says which devices it matches,
what hardware it needs (device, DMA, IRQ, firmware) and which driver interface version it speaks.
the supervisor only hands a driver what its manifest asks for.

the driver ABI and the port libraries (nicport, blockport) live in the Artery repo and are tagged by version.

## drivers

- `bluetooth/btusbd`: USB Bluetooth controller, bluetooth
- `net/bcm57765d`: Broadcom BCM57765 gigabit, network
- `power/mt6375d`: MediaTek MT6375 charger and USB-C port controller, read only (cable, VBUS, charger state), power
- `power/mm8013d`: MM8013 fuel gauge on the MT6897 I2C host, read only (capacity, voltage, current, temperature), power
- `net/cdcnetd`: USB CDC ECM and NCM ethernet, network
- `net/e1000d`: Intel 82540EM, network
- `net/vmxnet3d`: VMware vmxnet3, network
- `storage/virtioblkd`: virtio block, storage
- `storage/pvscsid`: VMware PVSCSI, storage
- `storage/mmcd`: MediaTek MT6897 microSD host (`mmc@11240000`), storage, one card as a block device. Refuses at bring-up until the clock gates and the card supply are granted
- `storage/ufsd`: MediaTek UFS host controller (`mediatek,mt8183-ufshci`), storage, LUN 0 only. The JEDEC UFSHCI register, UPIU and SCSI layer is its `src/ufshci` module
- `wifi/iwxd`: Intel AX210 Wi-Fi, wifi
- `wifi/ath9kd`: Atheros AR9271 USB Wi-Fi, hardware cipher, wifi
- `wifi/rtl8812aud`: Realtek RTL8812AU USB Wi-Fi, firmware up only, does not serve `wifiport` yet, wifi
- `wifi/rtlacd`: Realtek RTL8821CU USB Wi-Fi on 2.4 and 5 GHz, wifi
- `wifi/rtlnd`: Realtek RTL8188EU USB Wi-Fi, wifi

## shared libraries

code two or more drivers run is a library package under `<class>/lib/<name>`, never inside a driver. a library has no `driver.toml`, so `drivercat` skips it. drivers are `<class>/<name>d`, and the workspace lists `wifi/*d` next to `wifi/lib/*` so the two do not mix.

- `i2c/lib/mtki2c`: MediaTek I2C host of the MT6897 (`mediatek,mt6897-i2c`), polled FIFO transfers over a register window. `mt6375d` and `mm8013d` use it
- `usb/lib/usbgrant`: descriptor walk, control transfers, bulk and interrupt transfers on regions, over the usb interface grant. `btusbd`, `cdcnetd` and every USB Wi-Fi driver use it
- `wifi/lib/softmac`: the station session, channel plans with radar channels passive, keys, the `wifiport` and `nicport` channels and the firmware blob fetch for a radio that moves 802.11 frames. a driver picks software CCMP or the chip's key slots. every SoftMAC USB driver uses it
- `wifi/lib/rtlusb`: Realtek vendor register bus, efuse, register table interpreter, transmit queue
- `wifi/lib/mtusb`: MediaTek transfer framing, command channel, vendor register requests

## tools


`catalog.toml` lists every driver with its match ids, class, role, interface, grants, firmware and arch. it is generated, see drivercat below.

## layout

one workspace, one package per driver, drivers grouped in a folder per class. the package name is the binary name.
this is the one place the Artery repos are not flat, so a driver is easy to find as the list grows.

```
net/e1000d/
  Cargo.toml
  driver.toml
  build.rs
  manifests/e1000d.manifest
  src/
storage/pvscsid/
net/ storage/ input/ wifi/ audio/ display/ platform/ bluetooth/
usb/lib/usbgrant/
wifi/lib/softmac/
drivercat/
catalog.toml
```

the folder is the driver's `class`. a test fails if they differ. add a folder to `members` in the root `Cargo.toml` when its first driver lands. a class folder that also holds libraries is listed as `wifi/*d` so the library folder is not read as a driver.
the manifest is the format Artery already uses. the kernel enforces it, nothing else does.

## driver.toml

```
name = "e1000d"
class = "net"
role = "ethernet"
arch = ["x86_64"]
interface = "nicport"
interface_version = 1
match = ["pci:8086:100e"]
grants = ["console", "pci-function", "service-control"]
firmware = []
```

- `class`: net, storage, input, wifi, audio, display or platform. same as the folder
- `role`: what the system starts around the driver, wifi, ethernet, storage, input, audio, display or other. the manifest says it too, with a `role ethernet` line, and `drivercat check` fails when the two differ or the word is not one of these. at boot a `wifi` driver listed in the system image gets `wland` and `netd` wired to it and the shell gets the Wi-Fi session, an `ethernet` driver gets `netd` wired to it, and the other roles start on their own
- `arch`: arches the driver is built and packaged for
- `interface`: the port library the driver speaks, nicport or blockport
- `interface_version`: the version that port reports. leave it out if the port has none
- `match`: device ids, `pci:vendor:device`, `usb:vendor:product`, or `usb:class:subclass:protocol` for an interface class on any vendor; `usb:vendor:class:subclass:protocol` names one vendor's interface class
- `grants`: names of the manifest entries the driver needs
- `firmware`: serum packages it needs. empty if none

## drivercat

host tool in `drivercat/`, its own workspace so the artery build of the drivers does not pick it up.

```
drivercat <repo> check      folder equals class, role is defined and equals the manifest's, grants and match equal the manifest, catalog.toml is current
drivercat <repo> catalog    write catalog.toml
drivercat <repo> index <binaries> <archives> <index> <url-base> <abi>
```

`check` is also a test, so `cargo test` in `drivercat/` catches a driver that was moved, renamed or got out of step with its manifest.
`index` packs the built binaries (`<binaries>/<arch>/<name>`) into serum archives and writes a signed index with serum-feed. it signs with the serum test keys, so what it writes is for tests only. artery-index keeps one such sample.
drivercat needs `../serum` and `../Artery` checked out next to this repo.

## building

the drivers depend on Artery by path, so check out Artery next to this repo:

```
Artery/
artery-drivers/
```

Artery's `isobuild.sh` finds `../artery-drivers` and packs every driver in the workspace into the image.
run `cargo fmt`, `clippy` and `test` here as usual, they work on the host. run them in `drivercat/` too.

## releases

the path deps all sit in `[workspace.dependencies]` in the root `Cargo.toml`.
for a release, swap each one for a git dep on the Artery repo at an ABI tag:

```
artery-abi = { git = "<artery remote>", tag = "abi-v1" }
```

a driver builds against the tag it names. a tag moves only when the driver ABI or a port library breaks.

## licence

the repo is MPL-2.0, see `LICENSE`. two parts carry their own licence:

- `wifi/rtl8812aud/src/tables.rs` and `power.rs`: BSD-3-Clause. the Realtek source is dual licensed and we take the BSD side. see `wifi/rtl8812aud/src/LICENSE-BSD-3`
- `wifi/ath9kd/src/ini/`: ISC. see `wifi/ath9kd/src/ini/LICENSE-ISC`

a file that names one of these licences in its header is under that licence, not MPL-2.0.

