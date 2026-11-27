# ath9kd

Ring-3 driver for the Atheros AR9271 802.11n USB chip (`ath9k_htc` firmware). SoftMAC: the host
builds and reads 802.11 frames, so `wland` keeps doing scan, authentication and WPA2.

```
src/htc.rs, wmi.rs   command channel to the target firmware
src/bringup.rs       firmware download, service connect, command channel up
src/chip.rs, reset.rs, ini/, eeprom/, calib/, channel.rs   the radio: identify, reset, tune, calibrate
src/mac.rs, station.rs, keys.rs   MAC setup, station interface and nodes, hardware key cache
src/tx.rs, rx.rs, stream.rs       bulk framing, receive status and decrypt flags
src/radio.rs         the radio boundary: tune, bind, install keys, transmit, poll
src/driver.rs        `Radio` as the `softmac` radio with the hardware cipher
src/hardware.rs      target only: the transport over `usbgrant`
src/main.rs          target only: firmware fetch, bring-up, event loop, wifiport and nicport
```

The cipher is the chip's. A pairwise or group key from `wland` goes into the hardware key cache. A frame
sent under the pairwise key carries a CCMP header from the `softmac` session and the chip adds the
MIC. A received frame is decrypted by the chip and reaches the session with its CCMP header and MIC
removed.

The AR9271 register values come from the Atheros ath9k initial value lists (ISC licence).

The firmware is never in this repository. The driver asks `firmwared` for chip `ar9271`, version
`1.4.0`, role `htc`.
