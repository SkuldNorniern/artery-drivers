# bcm57765d

ring 3 driver for the broadcom BCM57765 gigabit ethernet controller (pci 14e4:16b4), the one in the 2012 macbook pro. it speaks nicport version 1.

host tests only. not run on hardware.

## layout

```
src/regs.rs     register offsets and bit values
src/ring.rs     descriptor encoding, ring cursors, control block words
src/phy.rs      management interface words, link decode
src/bringup/    bring-up steps over a register trait
src/device.rs   nicport device over BAR0 and DMA
src/main.rs     claim and run
```
