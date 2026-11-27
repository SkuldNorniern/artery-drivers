# rtlacd

Ring-3 driver for the Realtek 802.11ac USB chip RTL8821CU, 1x1 on 2.4 and 5 GHz. SoftMAC, with
CCMP in the driver through `softmac`; the chip's own cipher is off.

Nothing here has run on a chip. QEMU has no USB Wi-Fi. Every claim below is host-tested against a
fake written from the same understanding as the driver, or it is not tested at all. Register
addresses, descriptor bit positions and the firmware copy sequence are from memory of the chip's
behaviour and are the first thing to check against a bus trace.

## what the driver owns

```
src/firmware.rs  image container, chunk packets, internal DMA copy, checksum
src/regs.rs      the registers the driver itself touches
src/txdesc.rs    48-byte transmit descriptor, checksum over the first 32 bytes
src/rxdesc.rs    24-byte receive descriptor, driver info, aggregation walk, signal
src/device.rs    open in order, band and channel change, transmit classification, receive
src/main.rs      target only: requests, event loop, wifiport and nicport
```

## firmware

Closed. The driver asks `firmwared` for chip `rtl8821cu`, version `1`, roles `fw` and `tables`.

`tables` is the container in `../lib/rtlusb/README.md`. Besides the common sections it needs
`firmware prepare` (before the first chunk), `firmware chunk` (before each chunk, clears the
page-valid flag) and `firmware start` (after the last copy). `band2g` is required; `band5g` is
optional, and the channel plan covers 5 GHz only when it is present.

`fw` is not the vendor file. It is a container the packager builds from it:

```
header   "RTLF", version 1, section count (u8, 1 to 4), image version (u16)
section  kind (u8), three zero bytes, load address (u32, multiple of 4), length (u32), data
```

Each section's data includes the checksum words the vendor image carries after it. Nothing makes
that container yet.

## flow

`enable`, `firmware prepare`, then for each section in chunks of 2048 bytes: `firmware chunk`, one
bulk out on the first out endpoint carrying a beacon-queue descriptor and the chunk, wait for the
page-valid flag, then the internal DMA copy from the transmit buffer to the load address with
checksum (reset on the first chunk of a section, continued after), wait for the copy, and after
the last chunk of a section check the checksum flag. Then `firmware start`.

Then the efuse (address at 0x107), `mac`, `baseband`, `agc` and `radio`, the station address,
crypto off, receive filter and receive config.

A channel above 14 applies `band5g` the first time and whenever the band changed from 2.4 GHz;
the radio register 0x18 gets the channel and the 5 GHz band bits. Channels 36 to 165 are in the
plan; the ones that need radar detection (52 to 144) are listened on and never probed.

Management frames go at 1 Mbit/s on 2.4 GHz and 6 Mbit/s on 5 GHz, data at 24 Mbit/s. There is no
rate control and no 80 MHz or HT/VHT rates.

## dongles

`driver.toml` matches 0bda:c811, 0bda:c820, 0bda:c821, 0bda:c82a, 0bda:c82b, 0bda:b82b, 0bda:b820,
7392:c811 and 7392:d811. RTL8822BU is not matched: it is two-stream and its firmware flow differs.

## what is proven and what is not

| piece | state |
| --- | --- |
| image container | host-tested |
| firmware chunks, descriptor, copy, checksum, start order | host-tested against a fake. Hardware-unproven |
| bring-up order, address, filters | host-tested against a fake. Hardware-unproven |
| band switch and channel registers for both bands | host-tested against a fake. Hardware-unproven |
| transmit and receive descriptors | host-tested for the layout written here. Hardware-unproven |
| scan across both bands, passive on radar channels | host-tested |
| USB glue and event loop | builds for the target. Not run |

## on hardware, look for

```
rtlacd: firmware <version> running, <n> bulk out endpoints, 2.4 and 5 GHz
```

Failures name the stage: `firmware packet was not accepted`, `firmware page was not stored`,
`firmware copy did not finish`, `firmware checksum rejected`, `no station address in efuse`.
