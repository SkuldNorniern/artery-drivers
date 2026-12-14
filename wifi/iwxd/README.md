# iwxd

ring 3 driver for the intel AX210 (pci 8086:2725, firmware family `ty-a0-gf-a0`). it owns the pcie side of the card: bring-up, firmware load, receive ring and host command queue. on top of that it runs the station path: scan, join, keys, one transmit queue. it serves `wifiport` towards `wland` and `nicport` towards `netd`.

firmware is the signed `ty-a0-gf-a0-ucode` and `ty-a0-gf-a0-pnvm` packages, version 77, installed through serum. the driver asks `firmwared` for them. they are never in this repository.

host tests only, against a fake device. not run on hardware.

not implemented: rate scaling (every frame goes at 6 Mbps), power save, directed probes before a bind, 40 MHz and wider.

## layout

```
src/firmware/          ucode TLV container and PNVM parsers, no allocation
src/pcie/              register trait, DMA arena, context info, bring-up, receive ring, command queue
src/station/           command ids and layouts, encoders, reply parsers, transmit queue, radio
src/fake/              fake device model, tests only
src/hardware.rs        register and DMA traits over the PCI grant (target only)
src/service_blob.rs    read-only firmware blobs from firmwared (target only)
src/main.rs            claim, fetch firmware, bring up, serve, stop on request
```
