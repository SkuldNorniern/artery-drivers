# mtusb

what the mediatek USB wifi drivers share: transfer framing, the command channel to the firmware and the vendor register requests. it owns no chip. a driver names its own registers and command numbers.

## layout

```
src/dma.rs      info word, command and packet wrap, aggregated receive segments
src/mcu.rs      command channel: sequence numbers that skip zero, wait for the done event
src/vendor.rs   vendor requests on the control pipe: 32-bit register read and write, device mode
```

`vendor.rs` is a trait over `usbgrant::bus::Control`. a driver calls `usb.read(address)` on its own transport. the command channel is `Mcu::send` over `usbgrant::bus::Pipes`.
