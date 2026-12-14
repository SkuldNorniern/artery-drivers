# rtlnd

ring 3 driver for the realtek RTL8188EU 802.11n usb chip. softmac: the host builds and reads 802.11 frames, and wland does scan, authentication and wpa2. CCMP runs in the driver through `softmac`. the chip's own cipher is off.

open runs the `enable` table, sets the command register, downloads the firmware, reads the efuse, runs the `mac`, `baseband`, `agc` and `radio` tables, then writes the station address, turns hardware crypto off and opens the receive filter. the station address is read from the efuse and never printed.

channel change rewrites the low byte of radio register 0x18 from the value the `radio` table last wrote there. channels 1 to 13 are offered.

management frames go to the first bulk out endpoint at 1 Mbit/s. data goes to the second endpoint, or the first when there is one, at 24 Mbit/s. there is no rate control. one transfer is in flight at a time.

the firmware is closed. the driver asks `firmwared` for chip `rtl8188eu`, version `1`, roles `fw` and `tables`. `fw` is the vendor image with its 32-byte header. `tables` is the container described in `../lib/rtlusb/README.md`.

`driver.toml` matches 0bda:8179, 0179, 2001:3310, 330f, 07b8:8179, 056e:4008, 0df6:0076, 2357:010c and 0b05:18f0. RTL8192EU and RTL8188FU are not matched.

host tests only, against a fake device. not run on hardware.

## layout

```
src/firmware.rs   32-byte image header, download in pages through the 0x1000 window, checksum, start
src/regs.rs       registers the driver touches
src/txdesc.rs     32-byte transmit descriptor and its checksum
src/rxdesc.rs     24-byte receive descriptor, driver info, aggregation walk, signal
src/device.rs     open, channel change, transmit classification, receive
src/main.rs       target only: requests, event loop, wifiport and nicport
```
