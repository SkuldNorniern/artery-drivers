# mtusb

What the MediaTek USB Wi-Fi drivers share: the transfer framing, the command channel to the
firmware and the vendor register requests. It owns no chip. A driver names its own registers and
its own command numbers.

## layout

```
src/dma.rs     info word, command and packet wrap, aggregated receive segments
src/mcu.rs     command channel: sequence numbers that skip zero, wait for the done event
src/vendor.rs  vendor requests on the control pipe: 32-bit register read and write, device mode
```

`vendor.rs` is a trait over `usbgrant::bus::Control`, so a driver calls `usb.read(address)` on its
own transport. The command channel is `Mcu::send` over `usbgrant::bus::Pipes`.
