# artery-drivers

ring 3 drivers for Artery. display and GPU drivers are in artery-graphics.

each driver is its own program and gets only what its `driver.toml` asks for.
the kernel enforces it.

## layout

- drivers: `<class>/<name>d`
- shared code: `<class>/lib/<name>`
- every driver with its match and grants: `catalog.toml` (generated, don't edit)

tablet and phone drivers refuse registers that are not proven yet. the refusal says which fact is missing.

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

match is `pci:vendor:device`, `usb:vendor:product`, `usb:class:subclass:protocol` or `dt:compatible@address`.
firmware lists serum packages.

## drivercat

```
drivercat <repo> check      manifests, folders and catalog.toml agree
drivercat <repo> catalog    write catalog.toml
drivercat <repo> index <binaries> <archives> <index> <url-base> <abi>
```

`index` signs with the serum test keys, test only.

## building

check out Artery and the other Artery repos next to this one. Artery's image build packs every driver.
`cargo fmt`, `clippy` and `test` run on the host, also in `drivercat/`.

## licence

MPL-2.0, see `LICENSE`. except:

- `wifi/rtl8812aud/src/tables.rs` and `power.rs`: BSD-3-Clause (`wifi/rtl8812aud/src/LICENSE-BSD-3`)
- `wifi/ath9kd/src/ini/`: ISC (`wifi/ath9kd/src/ini/LICENSE-ISC`)
