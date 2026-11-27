# rtlnd

Ring-3 driver for the Realtek 802.11n USB chip RTL8188EU. SoftMAC: the host builds and reads 802.11
frames, so `wland` keeps doing scan, authentication and WPA2. CCMP runs in the driver through
`softmac`; the chip's own cipher is off.

Nothing here has run on a chip. QEMU has no USB Wi-Fi. Every claim below is host-tested against a
fake written from the same understanding as the driver, or it is not tested at all. The register
addresses, descriptor bit positions and sequences are from memory of the chip's behaviour and are
the first thing to check against a bus trace.

## what the driver owns

```
src/firmware.rs  32-byte image header, download in pages through the 0x1000 window, checksum, start
src/regs.rs      the registers the driver itself touches
src/txdesc.rs    32-byte transmit descriptor and its checksum
src/rxdesc.rs    24-byte receive descriptor, driver info, aggregation walk, signal
src/device.rs    open in order, channel change, transmit classification, receive
src/main.rs      target only: requests, event loop, wifiport and nicport
```

Open runs the `enable` table, sets the command register, downloads the firmware, reads the efuse,
runs `mac`, `baseband`, `agc` and `radio`, then writes the station address, turns hardware crypto
off, opens the receive filter and sets the receive config. The station address is read from the
efuse and never printed.

Channel change rewrites the low byte of radio register 0x18 from the value the `radio` table last
wrote there. A `radio` table that never writes it refuses every channel. Channels 1 to 13 are
offered; the chip stays on 2.4 GHz.

Management frames go to the first bulk out endpoint at 1 Mbit/s, data to the second (or the first
when there is one) at 24 Mbit/s. There is no rate control. One transfer is in flight at a time.

## firmware

Closed. The driver asks `firmwared` for chip `rtl8188eu`, version `1`, roles `fw` and `tables`.
`fw` is the vendor image as shipped, with its 32-byte header. `tables` is the container described in
`../lib/rtlusb/README.md`.

## dongles

`driver.toml` matches 0bda:8179, 0bda:0179, 2001:3310, 2001:330f, 07b8:8179, 056e:4008, 0df6:0076,
2357:010c and 0b05:18f0. RTL8192EU and RTL8188FU are not matched: their firmware and descriptors
differ and nothing here handles them.

## what is proven and what is not

| piece | state |
| --- | --- |
| vendor register requests, widths, blocks, polls | host-tested (`rtlusb`) |
| descriptor walk, endpoint choice | host-tested (`usbgrant`, `rtlusb`) |
| efuse decode, address check | host-tested (`rtlusb`) |
| table container and interpreter | host-tested (`rtlusb`) |
| firmware header, paged download, checksum and start | host-tested against a fake. Hardware-unproven |
| bring-up order, address, filters, channel change | host-tested against a fake. Hardware-unproven |
| transmit descriptor fields and checksum | host-tested for the layout written here. Hardware-unproven |
| receive walk at 128-byte boundaries, crc flag, signal | host-tested. Hardware-unproven |
| scan, beacon to the stack, through `softmac` | host-tested |
| WPA2-PSK and encrypted data | host-tested in `softmac` against `wifisim` |
| USB glue and event loop | builds for the target. Not run |

## on hardware, look for

```
rtlnd: firmware <version> running, <n> bulk out endpoints
```

then a scan listing in the Wi-Fi panel. Failures name the stage: `configuration descriptor`,
`register tables lack`, `firmware checksum rejected`, `firmware did not start`, `no station address
in efuse`. Check first: the vendor request number and value layout, the firmware window and page
select, the efuse access registers, the receive alignment, and the transmit descriptor fields.
