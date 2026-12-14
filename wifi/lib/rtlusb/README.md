# rtlusb

what the realtek USB wifi drivers share: the vendor register request, the efuse reader, the register table container and the transmit queue. it owns no chip. each driver names its own registers and descriptors.

## layout

```
src/bus.rs        vendor request 5 (read 0xC0, write 0x40, address in wValue), widths 1, 2, 4
src/endpoints.rs  bulk in and bulk out endpoints, from the descriptor walk in usbgrant
src/efuse.rs      physical efuse read, logical map decode, station address check
src/tables.rs     register table container, steps and the interpreter
src/queue.rs      eight transmit units, one in flight, one extra byte on a packet boundary
src/rate.rs       realtek rate numbers
```

## register tables

a chip's constant sequences (power on, MAC, baseband, AGC and radio values, band switches, firmware start) are data. a driver asks `firmwared` for the file as role `tables`.

```
header   "RTLT", version 1, section count (u8), two zero bytes
section  kind (u8), zero byte, entry count (u16 little endian), then 12-byte entries
entry    op (u8), width (u8), address (u16), first (u32), second (u32), little endian
```

sections: enable 1, mac 2, baseband 3, agc 4, radio 5, disable 6, band2g 7, band5g 8, firmware prepare 9, firmware chunk 10, firmware start 11. a kind appears at most once.

ops: write 1 (`first` is the value), update 2 (`first` clears, `second` sets), poll 3 (until `read & first == second`, 1000 reads one millisecond apart), delay 4 (`first` microseconds), radio 5 (`address` is the radio register, `first` the 20-bit value).

a container with an unknown kind, a repeated kind, a bad width, a radio register above 0xFF or a radio value above 20 bits is refused before any register is written.

the transfers, descriptor walk and bulk lanes are `usbgrant`.
