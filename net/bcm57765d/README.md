# bcm57765d

Ring-3 driver for the Broadcom BCM57765 gigabit Ethernet controller (PCI 14e4:16b4), the one in
the 2012 MacBook Pro. It speaks nicport version 1.

Nothing here has run on the controller. QEMU has no model of it. The register map and the
descriptor layouts come from reading the public Linux `tg3` header for their meaning. A host test
that shares the author's reading cannot find a wrong reading.

## layout

```
src/regs.rs       register offsets and bit values
src/ring.rs       descriptor encoding, ring cursors, control block words
src/phy.rs        management interface words, link decode
src/bringup/      the bring-up steps over a register trait, and their host tests
src/device.rs     the nicport device over BAR0 and DMA, target only
src/main.rs       claim and run
```

## bring-up order

1. Enable memory space and bus mastering in PCI config, map BAR0.
2. Write the host control register, put the firmware signature in controller memory, reset the
   core clock.
3. Wait, restore the PCI command register, enable the memory arbiter.
4. Wait up to one second for bootcode to write back the inverted signature. Silence with the
   SRAM data signature absent means no bootcode, and bring-up continues. Silence with the
   signature present is a failed reset.
5. Read the station address from the bootcode mailbox when it is tagged, else from the MAC
   address registers. An all-zero or multicast address fails bring-up.
6. Describe the send ring, the return ring and the standard receive ring. Disable the unused
   control blocks. Point the status block at host memory.
7. Start the buffer manager, set the MTU, program coalescing, then enable the receive and send
   engines in order, transmit and receive MAC last.
8. Reset the PHY, advertise 10, 100 and 1000 megabits, restart auto-negotiation.
9. Post receive buffers, move the producer mailbox, unmask interrupts.
10. On link, set the MAC port mode and duplex from the PHY auxiliary status.

## what proves it

| piece | state |
| --- | --- |
| descriptor and control block encoding, return decode, cursor wrap | host-tested. Hardware-unproven |
| bring-up order, firmware wait, buffer manager wait, management interface waits | host-tested against a fake. Hardware-unproven |
| link speed and duplex decode, MAC port mode | host-tested. Hardware-unproven |
| claim by PCI id, build for the target | builds and lints. Never run |

## not done

These steps in the Linux driver are not written here and may be needed on the real part.

- NVRAM and APE locking around reset.
- PCIe link and clock power settings, CPMU programming.
- DMA read and write control tuning, read and write DMA mode flags beyond enable.
- Buffer manager watermarks, left at power-on values.
- Receive rules, so only the default class is used.
- Statistics block, checksum offload, VLAN, jumbo frames, multiple rings.

## what to look for on hardware

A part without bootcode must not print `bcm57765d: firmware did not answer the reset`. Expect the
link line next. The errors that remain are `bcm57765d: firmware did not answer the reset` (bootcode
ran and hung), `no valid station address`, `datapath did not start` and `phy did not answer`. Then
the link line and speed. The PHY address is 1.
