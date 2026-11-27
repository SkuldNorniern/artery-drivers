# rtl8812aud

Ring-3 driver for the Realtek RTL8812AU 802.11ac USB chip. It brings the chip up as far as a
running firmware and does not serve `wifiport` yet, so the system image does not list it.

```
src/probe.rs     configuration descriptor, vendor interface bulk pipes, system config register
src/power.rs     card enable sequence over the USB power register map
src/mac.rs       link table and FIFO layout
src/firmware.rs  download through register writes, checksum, start, wait for ready
src/h2c.rs       host to firmware command mailbox
src/efuse.rs     physical read of the 512-byte efuse, board options for the PHY context
src/baseband.rs  baseband, AGC and radio initial values from the tables
src/phy.rs       PHY condition evaluation for the tables
src/tables.rs    register initial values
src/main.rs      target only: probe, fetch firmware, power, firmware download, hold
```

The register bus, the efuse decode and the one-byte-at-a-time register requests are `rtlusb`. The
descriptor walk and the USB transfers are `usbgrant`. The firmware blob fetch is `softmac::blob`.

The firmware is never in this repository. The driver asks `firmwared` for chip `rtl8812a`,
version `52.14`, role `nic`.
