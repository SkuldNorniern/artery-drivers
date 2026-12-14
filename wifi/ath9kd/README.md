# ath9kd

ring 3 driver for the atheros AR9271 802.11n usb chip (ath9k_htc firmware). softmac: the host builds and reads 802.11 frames. wland does scan, authentication and wpa2.

the cipher is the chip's. a pairwise or group key from wland goes into the hardware key cache.

the firmware is not in this repository. the driver asks firmwared for chip `ar9271`, version `1.4.0`, role `htc`.

host tests only. not run on hardware.

## layout

```
src/htc.rs, wmi.rs                 command channel to the target firmware
src/bringup.rs                     firmware download, service connect, command channel up
src/chip.rs, reset.rs, ini/, eeprom/, calib/, channel.rs   identify, reset, tune, calibrate
src/mac/, station.rs, keys.rs      MAC setup, station interface, hardware key cache
src/tx.rs, rx.rs, stream.rs        bulk framing, receive status, decrypt flags
src/radio.rs                       radio boundary: tune, bind, keys, transmit, poll
src/driver.rs                      Radio as the softmac radio with the hardware cipher
src/hardware.rs                    target only: transport over usbgrant
src/main.rs                        target only: firmware fetch, bring-up, event loop
```

## licence

`src/ini/` is ISC, see `src/ini/LICENSE-ISC`.
