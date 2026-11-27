# softmac

The driver side of a SoftMAC radio's `wifiport` and `nicport` sessions, for a driver that moves
802.11 frames and does not run the station itself.

```
src/air.rs      the two calls a session makes on a radio: tune and transmit
src/link.rs     hello, channel plans (2.4 GHz, 2.4 plus 5 GHz, radar channels passive), sweep, EAPOL frame
src/cipher.rs   pairwise, group and integrity keys, CCMP and BIP through wland
src/session.rs  scan dwell, keys, carrier, data both ways, received frame routing
src/ports.rs    target only: the wifiport and nicport channels and the packet pool
src/blob.rs     target only: ask firmwared for a blob and map it read-only
```

Used by every Wi-Fi driver that moves frames and leaves the station to wland. Host tests cover the session against fakes and a full WPA2-PSK
exchange against `wifisim`'s access point.
