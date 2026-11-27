# softmac

The driver side of a SoftMAC radio's `wifiport` and `nicport` sessions, for a driver that moves
802.11 frames and does not run the station itself.

```
src/air.rs      the calls a session makes on a radio: tune and transmit, and for a hardware cipher key slots and bind
src/link.rs     hello, channel plans (2.4 GHz, 2.4 plus 5 GHz, radar channels passive), sweep, EAPOL frame
src/cipher.rs   the cipher choice, pairwise, group and integrity keys, CCMP and BIP through wland
src/session.rs  scan dwell, keys, carrier, data both ways, received frame routing
src/ports.rs    target only: the wifiport and nicport channels and the packet pool
src/blob.rs     target only: ask firmwared for a blob and map it read-only
```

Used by every Wi-Fi driver that moves frames and leaves the station to wland. Host tests cover the session against fakes and a full WPA2-PSK
exchange against `wifisim`'s access point.

## cipher choice

A driver picks `Cipher::Software` or `Cipher::Hardware` when it builds the session.

`Software` runs CCMP in the session through wland. The radio gets and returns encrypted frames.

`Hardware` leaves the cipher to the radio. A pairwise or group key is handed to
`Air::install_key` and `Air::remove_keys` clears the slots, and a refused install is reported to
wland as `NoKeySlot`. A frame sent under the pairwise key leaves the session with the protected
flag set and a CCMP header that carries a counting packet number, and the radio adds the MIC. A frame
the radio decrypted arrives with `Received::decrypted` set, its CCMP header and MIC removed. A
protected frame that arrives without the flag is dropped. The BIP integrity key stays in the session in
both choices, because radios do not check it.
