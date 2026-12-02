# iwxd

Ring-3 driver for the Intel AX210 (PCI 8086:2725, firmware family `ty-a0-gf-a0`). It owns the
PCIe side of the card (bring-up, firmware load, receive ring, host command queue) and the station
path on top of it: scan, join, keys, one transmit queue, `wifiport` towards `wland` and `nicport`
towards `netd`.

Nothing here has run on an AX210. QEMU has no model of the card. Every claim below is either
host-tested against a fake device written from the same understanding as the driver, or not
tested at all. A fake that shares the author's assumptions cannot find a wrong assumption.

## layout

```
src/firmware/   ucode TLV container and PNVM parsers, no allocation
src/pcie/       register trait, DMA arena, context info, bring-up, receive ring, command queue
src/station/    command ids and layouts, encoders, reply parsers, transmit queue, the radio
src/fake/       fake device model, tests only
src/hardware.rs the register and DMA traits over the PCI grant, BAR0, interrupt and pool
src/service_blob.rs  read-only firmware blobs from firmwared
src/main.rs     claim, fetch firmware, bring up, start the station path, serve, stop on request
```

`hardware.rs` and `service_blob.rs` only build for the target. Host tests cannot reach them.

## what is written and what proves it

| piece | state |
| --- | --- |
| ucode TLV parser: header, flags, API and capability words, runtime sections split at the CPU and paging separators, loader image, command versions | host-tested on synthetic containers built from the TLV layout. No Intel file is in the repo. Not run on a real `.ucode` |
| PNVM parser: SKU and hardware selection, version, chunks | host-tested on synthetic images. Not run on a real `.pnvm` |
| ownership handshake and reset, power-up, MAC access, peripheral register access | host-tested against the fake. Hardware-unproven |
| MSI and MSI-X selection from config space, MSI-X cause routing to one vector | host-tested. Hardware-unproven |
| DMA arena: sections, rings and structures carved from pool chunks of at most 1 MiB, 32-bit addresses, manifest budget enforced | host-tested. Real pool behaviour unproven |
| context info (104 bytes) and peripheral scratch (1660 bytes) encoding | host-tested by the fake decoding the same offsets. Offsets are from reading the Linux iwlwifi headers, not from Intel documentation. Hardware-unproven |
| firmware self-load kick: context address, loader address and size, boot control, `UREG_CPU_INIT_RUN` | host-tested for order and content. Hardware-unproven |
| ALIVE wait through the interrupt, alive notification v3 to v6 shapes | host-tested. Hardware-unproven |
| PNVM load, continuous and fragmented, doorbell and completion notification | host-tested. Hardware-unproven |
| receive ring: 248 posted 4 KiB buffers, several frames per buffer, recycling past the ring size | host-tested. Hardware-unproven |
| host command queue: 128 entries, wide header, first 20 bytes in block 0, doorbell, sequence matching, wrap, full queue, timeout, unsolicited notifications | host-tested. Hardware-unproven |
| error interrupt reported as a fault, stop resets the function and masks interrupts | host-tested. Hardware-unproven |
| claim, BAR0 map, config access, interrupt wait, pool allocation, firmware fetch | compiles for the host only. Never run |

| piece | state |
| --- | --- |
| command ids, versions, offsets and flags of every station command | named constants in `station/layout.rs`, one place. Read from the OpenBSD `iwx(4)` structure layouts. Hardware-unproven |
| encoders for the init, NVM, country, PHY context, MAC context, binding, station, key, session protection, queue, scan and transmit commands | host-tested against byte vectors built from the layouts. Hardware-unproven |
| parsers for the NVM, country, queue, scan complete, missed beacons and receive descriptor, with padding and decrypted frames | host-tested. Hardware-unproven |
| transmit queue 1: 64 descriptors, byte count table, first block of 20 bytes, header block, payload block | host-tested against the fake. Hardware-unproven |
| scan through the firmware, join in the order phy, mac, binding, station, queue, association, keys | host-tested against the fake. Hardware-unproven |
| `wifiport` and `nicport` served through `softmac` with the firmware cipher | host-tested in `softmac`. Never run with this driver |

Each stage prints `iwxd: step=<name> outcome=<ok|reason>` so a hardware log shows how far it got.
`docs/wifi.md` in Artery lists what is unproven and which line shows it. Not written: rate scaling
(every frame goes at 6 Mbps), power save, directed probes before a bind, 40 MHz and wider.

## gaps found while writing it

- The kernel caps one DMA allocation at 1 MiB. A firmware section is one contiguous allocation
  for the device, so a section larger than 1 MiB is refused with `TooLarge`. Section sizes of the
  pinned `ty-a0-gf-a0-77` image are not known here. If one exceeds 1 MiB the pool call needs a
  larger limit.
- There is no free path in the pool trait. Section copies, context info and the loader image stay
  reserved until the process exits, although the device no longer needs them after ALIVE.
- The kernel opens one message interrupt and chooses MSI or MSI-X. The driver detects which from
  config space and routes every cause to that vector. Per-queue vectors are not possible.
- Allocations are 32-bit so no span can cross a 4 GiB boundary, which the device does not accept.
- Offsets for the umac peripheral window (`0x300000`) and the hardware-revision test are fixed for
  AX210. Other Intel families are refused with `WrongDevice`.
- `arch` is x86_64 only. There is no cache maintenance for a non-coherent platform.
- `delay_us` for 1 ms and longer sleeps on a wait object with no registrations. Whether the
  kernel returns after the timeout in that case is unchecked.

## hardware steps, in order

Needs a machine with an AX210 that Artery owns, either the Razer or a host that passes the card
through with vfio-pci. Remove the card from the host driver first. For passthrough, add
`-device vfio-pci,host=<bus:dev.fn>` to the QEMU command line. Firmware needs the signed
packages `ty-a0-gf-a0-ucode` and `ty-a0-gf-a0-pnvm`, version `77`, installed through serum, and
`firmwared` on the same `supervise` line, reached through `iwxd`'s declared connector.

1. Check that `firmwared` returns both blobs: `fwprobe`-style request for `(ty-a0-gf-a0, ucode,
   77)` and `(ty-a0-gf-a0, pnvm, 77)`, length and hash as expected.
2. Check the kernel's IOMMU report. Without an enforcing IOMMU the card's firmware can reach
   host memory and `iwxd` is a crash domain only.
3. Start `iwxd` and read the console. On a desktop boot it starts when `/bin/iwxd` is in the system
   image's driver list and a `8086:2725` function is present, and its `role wifi` gets `netd` and
   `wland` wired to it and the shell its Wi-Fi panel. To run it alone, by hand:
   `supervise --no-client /bin/iwxd,connect=firmwared /bin/firmwared` and `svc wait iwxd 10000`.
   The driver is first on the line because the sealed PCI function is bound to the first image.
   Steps before the kick print one line, `iwxd: step=<name> outcome=<ok|reason>`. From the
   firmware sections on, a step prints `iwxd: step=<name> outcome=<ok|timeout|error> ms=<n>`, and
   the refused steps are followed by `halt`, which stops the function and clears its bus
   mastering before the process exits. Work through the steps below, stopping at the first line
   whose outcome is not `ok`.

   A refused bring-up exits with status 0, so the supervisor leaves the driver down instead of
   restarting it. The supervisor reports only the status, so the step line is the reason.
4. Registers: `registers read all ones` means BAR0 did not map or the card is in D3. Read config
   space and the BAR from the kernel before touching the driver. `hardware revision is not AX210`
   means the type bits of `CSR_HW_REV` differ from `0x420`. Print the raw value and compare.
5. Ownership: `card did not hand over ownership` means `NIC_READY` never set. Try the reset
   path alone with the DMA pool untouched.
6. Interrupt: `no message interrupt enabled` means neither MSI nor MSI-X is enabled in config
   space after `pci_interrupt` opened. The kernel must enable one.
7. Clock: `mac clock did not stabilise` means `INIT_DONE` never produced `MAC_CLOCK_READY`.
8. DMA: `step=firmware-sections-mapped outcome=error` means a section, ring or structure could not
   be placed. Compare the reserved bytes with the manifest budget of 16 MiB and the 1 MiB cap.
9. Kick and ALIVE: `step=alive outcome=timeout ms=2000` is the expected first failure. The
   `context-info-written` line must precede it with `outcome=ok`. In order of suspicion: scratch
   image map offset and size (128 and 1664 bytes), the loader image, interrupt mask and routing,
   bus mastering, peripheral register access, receive ring registers. Poll `CSR_INT` and the
   MSI-X cause registers directly to separate an interrupt that never fired from a notification
   that never arrived.
10. ALIVE status: `firmware reported failure` carries the status word. Read the firmware error log
    through the peripheral window before resetting.
11. PNVM: `step=pnvm-loaded outcome=timeout` after two seconds. Check that the SKU in the alive
    notification matches a section in the image, then the doorbell and the completion
    notification.
12. First command: `init` is the first command the driver sends, `INIT_EXTENDED_CFG` in the system
    group. It proves the command ring, the doorbell register, sequence matching and the wide
    header on silicon. Old-style opcodes go out in the wide header with group 1, because firmware
    from API 50 on rejects them in group 0; an echo in group 0 is expected to be refused.
13. Recovery: kill `iwxd`, confirm the function is reset before its DMA memory is released, then
    start it again.

The station steps after `ready` are listed in `docs/wifi.md` of Artery.

## references

Behaviour and layout ideas come from reading the Linux `iwlwifi` driver and OpenBSD `iwx(4)`.
No code from either is used. Firmware is the unmodified Intel `.ucode` and `.pnvm` delivered as a
signed package. It is never stored in this repository.
