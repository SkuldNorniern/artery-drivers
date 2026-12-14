# rtl8812aud

ring 3 driver for the realtek RTL8812AU 802.11ac usb chip. it brings the chip up to running firmware. it does not serve `wifiport`, so the system image does not list it.

the firmware is not in this repository. the driver asks `firmwared` for chip `rtl8812a`, version `52.14`, role `nic`.

## layout

```
src/probe.rs      configuration descriptor, vendor interface bulk pipes, system config register
src/power.rs      card enable sequence over the USB power register map
src/mac.rs        link table and FIFO layout
src/firmware.rs   download through register writes, checksum, start, wait for ready
src/h2c.rs        host to firmware command mailbox
src/efuse.rs      physical read of the 512-byte efuse, board options for the PHY context
src/baseband.rs   baseband, AGC and radio initial values from the tables
src/phy.rs        PHY condition evaluation for the tables
src/tables.rs     register initial values
src/main.rs       target only: probe, fetch firmware, power, download, hold
```

the register bus, efuse decode and register requests are `rtlusb`. descriptor walk and USB transfers are `usbgrant`.

## licence

`src/tables.rs` and `src/power.rs` are BSD-3-Clause, see `src/LICENSE-BSD-3`.
