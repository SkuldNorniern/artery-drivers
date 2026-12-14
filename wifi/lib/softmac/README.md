# softmac

the driver side of a softmac radio's `wifiport` and `nicport` sessions. for a driver that moves 802.11 frames and leaves the station to wland.

## layout

```
src/air.rs       calls a session makes on a radio: tune, transmit, key slots and bind
src/link.rs      hello, channel plans (2.4 GHz, 2.4 plus 5 GHz, radar channels passive), sweep, EAPOL frame
src/cipher.rs    cipher choice, pairwise, group and integrity keys, CCMP and BIP through wland
src/session.rs   scan dwell, keys, carrier, data both ways, received frame routing
src/ports.rs     target only: wifiport and nicport channels and the packet pool
src/blob.rs      target only: ask firmwared for a blob and map it read-only
```

host tests cover the session against fakes, and a full WPA2-PSK exchange against the `wifisim` access point.

## cipher choice

a driver picks `Cipher::Software` or `Cipher::Hardware` when it builds the session.

`Software` runs CCMP in the session. the radio gets and returns encrypted frames.

`Hardware` leaves the cipher to the radio. a pairwise or group key goes to `Air::install_key`, and `Air::remove_keys` clears the slots. a refused install is reported to wland as `NoKeySlot`. a frame sent under the pairwise key carries a CCMP header with a counting packet number, and the radio adds the MIC. a frame the radio decrypted arrives with `Received::decrypted` set and no CCMP header or MIC. a protected frame that arrives without the flag is dropped.

the BIP integrity key stays in the session in both choices, because radios do not check it.
