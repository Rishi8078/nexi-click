# Building apps for Nexi Click

How a native app (iPhone, Apple Watch, Android) talks to the Nexi Click server on the computer. The phone web page
(`web/controller.js`) and the Android app (`android/`) already work this way; use them as working examples.

There are three ways in. The first two share one port (6776 by default), over HTTP or HTTPS:

| | WebSocket `/ws` | HTTP `/api/pair`, `/api/input` | Bluetooth LE |
|---|---|---|---|
| For | iPhone, Android, the web page | Apple Watch buttons, Shortcuts, scripts | Apple Watch pointing |
| Pointer moves | Yes, at the phone's frame rate | Occasional ones only | Yes, 100 a second and more |
| Connection | One, kept open | One request per action | One, while the app is open |

watchOS doesn't let ordinary apps open a WebSocket or a raw socket, only plain HTTP requests
([TN3135](https://developer.apple.com/documentation/technotes/tn3135-low-level-networking-on-watchos)). HTTP is too
slow for pointing, so for that the watch talks to the computer over Bluetooth, the way
[WatchPointer](https://github.com/umarz317/WatchPointer) does. Pairing always happens over HTTP(S).

## 1. Find the computer

The QR code on the computer encodes its pairing link, for example:

```
http://192.168.0.117:6776/?pairCode=398866
```

Take the address and port from it, and the 6-digit code from `pairCode`. Without a camera (the watch), let people type
the address and the code shown on the computer. If the port is missing, use 6776.

## 2. Trust it (HTTPS)

Each computer makes its own certificate authority (CA) the first time it runs. It is limited to private IPv4 addresses,
so it can't vouch for any real website.

1. Fetch `http://<address>/ca.crt` (PEM) once, when pairing, and save it with the address.
2. Use `https://<address>/...` from then on. Accept the server's certificate only if it chains to that saved CA and is
   for that address. On Apple platforms that's `SecTrustSetAnchorCertificates` plus
   `SecTrustSetAnchorCertificatesOnly` in the `URLSession` delegate's server-trust challenge. On Android, see
   `onReceivedSslError` in `android/.../MainActivity.kt`.

This is trust on first use: the first fetch is over plain HTTP on your own network. Plain `http://` works for
everything too, but then the session token crosses the network unencrypted. On Apple platforms, plain HTTP to a local
address needs `NSAllowsLocalNetworking` in the app's `Info.plist`.

## 3. Pair, then keep the session token

Pairing turns the 6-digit code into a session token. Save the token (in the Keychain on Apple platforms) and use it from
then on; the code is only needed once. A token stays valid until it goes unused for 30 days, or someone presses
**New code** on the computer, which signs out every phone. Five wrong codes from one address lock pairing for 5
minutes.

An Apple Watch can pair by itself (type the code), or the iPhone app can hand it the address, the CA and its token over
WatchConnectivity. Both devices can use the same token.

## 4a. HTTP (Apple Watch, Shortcuts)

Pair:

```sh
curl -X POST https://192.168.0.117:6776/api/pair --cacert ca.crt -d '{"pairCode":"398866"}'
# 200 {"sessionToken":"…"}
# 401 {"error":"Pairing code rejected."}
# 429 {"error":"Too many attempts. Try again in a few minutes."}
```

Send input: one [message](#messages), or a list of them that run in order. If any message in the list is invalid,
none of them run.

```sh
curl -X POST https://192.168.0.117:6776/api/input --cacert ca.crt \
  -H "Authorization: Bearer $TOKEN" \
  -d '{"type":"shortcut","action":"play_pause"}'
# 200 {"ok":true}
# 200 {"ok":true,"volume":{"available":true,"level":45,"muted":false}}   after a volume message
# 400 {"error":"Invalid message."}
# 401 {"error":"Not paired. …"}   pair again
```

Send `[]` to check that the token still works. Requests may not have an `Origin` header from another site; native
apps send none. Keep one `URLSession` so the connection is reused (the server keeps an idle connection for 15 s).

## 4b. WebSocket (iPhone, Android)

Connect to `wss://<address>/ws` (or `ws://`). The server says hello first:

```json
{"type":"hello","appMode":"remote_control","hasTrustedSession":true,"pairCodeRequired":false}
```

Authenticate within 60 seconds, with the code the first time and the saved token after that:

```json
{"type":"auth","pairCode":"398866"}
{"type":"auth","sessionToken":"…"}
```

The server answers with `auth_ok`. It includes `sessionToken` only when you paired with the code, so save it then.
`screens` is the computer's display layout, which the air mouse's laser mode aims across.

```json
{"type":"auth_ok","sessionToken":"…","screens":{"desktop":[5120,1440],"main":[2560,0,2560,1440]},"inputMode":"system","appMode":"remote_control","remoteCursorVisible":true,"systemModeAvailable":true}
```

After that, the server sends `{"type":"volume_state","state":{"available":true,"level":45,"muted":false}}` and sends it
again after each volume message you send. A wrong code gets `{"type":"auth_error","message":"…"}`. Then send
[messages](#messages) as text frames, or pointer input as [binary frames](#binary-frames).

The server pings every 15 seconds. It closes the connection with code 4001 if you don't authenticate in time, 4003
after too many wrong codes, and 4008 after 30 minutes without input. When it closes, reconnect with the token.

## 4c. Bluetooth (Apple Watch pointing)

The computer runs a Bluetooth LE GATT service. It advertises the service ID and the computer's Bluetooth name; when
the name doesn't fit next to the 128-bit ID, the watch learns it on the first connection.

| Characteristic | UUID | Properties | Holds |
|---|---|---|---|
| Service | `88c20001-313a-4a28-a75b-456a09ede48e` | | |
| Challenge | `88c20002-313a-4a28-a75b-456a09ede48e` | read | 16 random bytes, new on every read |
| Input | `88c20003-313a-4a28-a75b-456a09ede48e` | write, write without response | One [binary frame](#binary-frames) or one JSON [message](#messages) per write |
| State | `88c20004-313a-4a28-a75b-456a09ede48e` | read, notify | `{"screens":{…},"volume":{…}}`, the same shapes as `auth_ok` and `volume_state` |

Sign in on every connection, with a token from [pairing](#3-pair-then-keep-the-session-token):

1. Connect and subscribe to State. Always subscribe: on macOS the subscription ending is how the computer notices the
   watch has gone.
2. Read Challenge.
3. Write to Input, with response:
   `{"type":"auth","proof":"<hex of HMAC-SHA256, key = the token's text as UTF-8, message = the challenge>"}`.
   The token itself never goes over the air. In Swift:
   `HMAC<SHA256>.authenticationCode(for: challenge, using: SymmetricKey(data: Data(token.utf8)))`.
4. Read State. It answers once you're signed in and fails with "insufficient authorization" if not. Check this way
   rather than relying on step 3's response, which some Bluetooth stacks don't wait for.

Each challenge answers one sign-in, so a recorded answer can't be replayed. Until a watch signs in, every write and
every State read is refused. When its link closes, any button it held is released and it has to sign in again.

Then send input:

- **Pointing**: binary frames written without response. For laser pointing, work out where the watch points across
  `screens` and send `0x02` (x, y) frames; `airLaserSpot` in `web/controller.js` does this for the phone. For
  trackpad-style pointing, send `0x01` (dx, dy). Send at the rate you sample motion (60–100 Hz); the computer smooths
  out Bluetooth's bursts.
- **Buttons, keys, the Digital Crown**: JSON messages written with response, the same as over the WebSocket.

Writes must fit in one packet. watchOS negotiates about 180 bytes, enough for every message here.

After a volume message, the computer notifies the new State.

### What the computer needs

- **macOS** asks once for Bluetooth access.
- **Windows** needs a Bluetooth adapter that can act as a peripheral; most built-in ones from recent years can.
- **Linux** uses BlueZ. `NEXI_CLICK_BT_ADAPTER=hci1` picks an adapter.
- `NEXI_CLICK_BLUETOOTH=0` turns the Bluetooth service off on every OS.

## Messages

JSON objects with a `type`. The same ones work over the WebSocket and `/api/input`.

| `type` | Fields | Does |
|---|---|---|
| `mouse_move_delta` | `dx`, `dy` (−2…2, fractions of the screen size) | Moves the cursor by that much, times the computer's pointer speed (1.8) |
| `mouse_move` | `x`, `y` (0…1, across the whole desktop) | Moves the cursor there (laser pointing) |
| `click` | `button` (`left`, `middle`, `right`; default `left`), `x`, `y` (0…1, required, ignored) | Clicks where the cursor is |
| `mouse_down`, `mouse_up` | the same as `click` | Holds and releases a button, for dragging |
| `scroll` | `deltaY` (wheel notches, positive = up) | Scrolls |
| `key` | `key`: a character, or a name like `Enter`, `Backspace`, `Escape`, `Tab`, `Space`, `ArrowUp`, `ArrowDown`, `ArrowLeft`, `ArrowRight`, `Home`, `End`, `PageUp`, `PageDown`, `Delete`, `F1`…`F12`, `MediaPlayPause` | Presses the key |
| `text` | `text` | Types the text |
| `shortcut` | `action`: `play_pause`, `seek_back`, `seek_forward`, `fullscreen`, `mute`, `captions`, `speed_up`, `speed_down`, `go_home`, `go_back`, `go_forward`, `reload` | Media and browser shortcuts. Seek, fullscreen, mute, captions and speed press YouTube's keys |
| `volume_adjust` | `delta` (−100…100, percentage points) | Turns the volume up or down |
| `volume_set` | `percent` (0…100) | Sets the volume |
| `volume_mute_toggle` | | Mutes or unmutes |
| `system_sleep`, `system_shutdown` | | Puts the computer to sleep or shuts it down |

Pointer moves go through a short queue on the computer that smooths out Wi-Fi bursts. Buttons and scrolls share that
queue, so a click never lands before the moves sent ahead of it.

## Binary frames

On the WebSocket and over Bluetooth, pointer input can also be sent as compact binary frames. Each is 1 tag byte followed by
little-endian `f32`s; button events carry a button byte (0 left, 1 middle, 2 right) first.

| Tag | Layout | Same as |
|---|---|---|
| `0x01` | `dx`, `dy` | `mouse_move_delta` |
| `0x02` | `x`, `y` | `mouse_move` |
| `0x03` | button, `x`, `y` | `mouse_down` |
| `0x04` | button, `x`, `y` | `mouse_up` |
| `0x05` | `deltaY` | `scroll` |
| `0x06` | button, `x`, `y` | `click` |

## Apple Watch: what fits where

- **Over HTTP** (works anywhere on the same Wi-Fi, no Bluetooth needed): the Digital Crown as `volume_adjust` or
  `scroll`; `shortcut` `play_pause`, `seek_back`, `seek_forward`; `key` `Enter`, `Escape` and the arrows as a D-pad;
  `click`.
- **Over Bluetooth** (within about 10 m of the computer): all of that, plus pointing at the screen.
