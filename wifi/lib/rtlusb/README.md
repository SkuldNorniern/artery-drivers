# rtlusb

What the Realtek USB Wi-Fi drivers share: the vendor register request, the
efuse reader, the register table container and the transmit
queue. It owns no chip. Each driver names its own registers and descriptors.

## layout

```
src/bus.rs        vendor request 5 (read 0xC0, write 0x40, address in wValue), widths 1, 2, 4
src/endpoints.rs  bulk in and bulk out endpoints, from the descriptor walk in `usbgrant`
src/efuse.rs      physical efuse read and logical map decode, station address check
src/tables.rs     register table container, steps and the interpreter
src/queue.rs      eight transmit units, one in flight, one extra byte on a packet boundary
src/rate.rs       Realtek rate numbers
```

## register tables

Every constant sequence a chip needs (power on, MAC, baseband, AGC and radio initial values, band
switches, firmware start) is data in a file the driver asks `firmwared` for as role `tables`.
Nothing of the kind is in the source or in this repository.

```
header   "RTLT", version 1, section count (u8), two zero bytes
section  kind (u8), zero byte, entry count (u16 little endian), then 12-byte entries
entry    op (u8), width (u8), address (u16), first (u32), second (u32), little endian
```

Sections: enable 1, mac 2, baseband 3, agc 4, radio 5, disable 6, band2g 7, band5g 8,
firmware prepare 9, firmware chunk 10, firmware start 11. A kind appears at most once.

Ops: write 1 (`first` is the value), update 2 (`first` clears, `second` sets), poll 3 (until
`read & first == second`, one millisecond between reads, 1000 reads), delay 4 (`first`
microseconds), radio 5 (`address` is the radio register, `first` the 20-bit value; written to the
serial interface address the driver was given). A container with an unknown kind, a repeated kind,
a bad width, a radio register above 0xFF or a radio value above 20 bits is refused before any
register is written.

The tables for a chip are made from the vendor's own initial value lists. No tool for that exists
yet, so a table file has to be written by hand or by a script the packager keeps.

The transfers themselves, descriptor walk and bulk lanes are `usbgrant`.
