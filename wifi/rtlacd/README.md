# rtlacd

ring 3 driver for the realtek RTL8821CU 802.11ac usb chip, 1x1 on 2.4 and 5 GHz. softmac, with CCMP in the driver through `softmac`. the chip's own cipher is off.

the firmware is closed. the driver asks `firmwared` for chip `rtl8821cu`, version `1`, roles `fw` and `tables`. `tables` is the container described in `../lib/rtlusb/README.md`. `fw` is a container the packager builds from the vendor image:

```
header   "RTLF", version 1, section count (u8, 1 to 4), image version (u16)
section  kind (u8), three zero bytes, load address (u32, multiple of 4), length (u32), data
```

channels 36 to 165 are in the plan. channels 52 to 144 need radar detection, so they are listened on and never probed.

management frames go at 1 Mbit/s on 2.4 GHz and 6 Mbit/s on 5 GHz. data goes at 24 Mbit/s. there is no rate control and no 80 MHz or HT/VHT rates.

`driver.toml` matches 0bda:c811, c820, c821, c82a, c82b, b82b, b820 and 7392:c811, d811. RTL8822BU is not matched.

host tests only, against a fake device. not run on hardware.

## layout

```
src/firmware.rs   image container, chunk packets, internal DMA copy, checksum
src/regs.rs       registers the driver touches
src/txdesc.rs     48-byte transmit descriptor, checksum over the first 32 bytes
src/rxdesc.rs     24-byte receive descriptor, driver info, aggregation walk, signal
src/device.rs     open, band and channel change, transmit classification, receive
src/main.rs       target only: requests, event loop, wifiport and nicport
```
