# KRATOS Link v1: phone <-> PC

The contract between `crates/kratos-phone` (Rust, PC side), `mobile/android` (Kotlin) and
`mobile/ios` (Swift). `vectors.json` holds fixed inputs and the exact outputs every side must
reproduce in its unit tests (regenerate with `node make-vectors.mjs`).

## Transport
- Plain WebSocket on the local network: `ws://<host>:47815/link` (the port is configurable). The PC listens, the phone connects.
- Confidentiality and authentication come from the layer below, not from TLS.
- The handshake uses text frames (JSON). Everything after it is binary frames (sealed).
- Maximum frame: 4 MiB. Handshake deadline: 10 s. `ping` every 20 s from the phone, which drops the link after 60 s of silence.
  A sleeping phone's timers stand still, so the PC sends `ping` itself after 25 s without a message and drops the link after 90 s of silence. A phone answers
  `pong`; an older one ignores the message and keeps to its own pings.
- `b64` below is always base64url without padding. JSON is UTF-8; unknown fields and unknown message types are ignored.

## Pairing code (QR or copied link)
`kratos://pair?v=1&i=<pairing id>&k=<b64 32-byte secret>&p=<port>&h=<host>,<host>,...&n=<url-encoded PC name>`

Limits, equal on all sides: at most 8 hosts, best route first; every host is a private, link-local, 100.64.0.0/10 or fc00::/7
address or a `*.local` name (loopback in tests only), anything else is refused; device and pairing ids at most 64 characters;
an `ask` at most 4000 characters; nonces exactly 16 bytes. Before authentication a frame is at most 2048 bytes and the
`text` of an `error` is never shown to a person. A request that carries an `Origin` header is refused.
- Hosts are tried in order: the PC's private IPv4 addresses, then `<computername>.local`.
- The secret is single use and dies after 5 minutes, or when the pairing sheet closes.

## Handshake
`psk` = the pairing secret (mode `pair`) or the stored device key (mode `device`). `id` = the pairing id or the device id.

1. phone -> PC `{"t":"hello","v":1,"mode":"pair|device","id":"...","epk":b64(65),"n":b64(16)}`
2. PC -> phone `{"t":"hello","v":1,"epk":b64(65),"n":b64(16),"mac":b64(32)}` or `{"t":"error","code":"..."}`
3. phone checks `mac`, then sends `{"t":"auth","mac":b64(32)}`; the PC checks it. Sealed frames follow.

`epk` = fresh ephemeral P-256 public key, uncompressed (`04 || X || Y`). `n` = 16 random bytes.

```
ss   = ECDH(own private, peer public)            X coordinate, 32 bytes
th   = SHA256("kratos-link-v1" 00 mode 00 id 00 epk_phone n_phone epk_pc n_pc)
okm  = HKDF-SHA256(salt = psk, ikm = ss, info = "kratos-link-v1 keys" || th, L = 128)
       k_phone_to_pc = okm[0..32]    k_pc_to_phone = okm[32..64]
       m_pc          = okm[64..96]   m_phone       = okm[96..128]
mac of the PC = HMAC-SHA256(m_pc, th)            mac of the phone = HMAC-SHA256(m_phone, th)
```
MACs are compared in constant time. Error codes: `version`, `unknown` (id not known here), `expired`, `auth`, `busy`.
An `error` before step 3 is unauthenticated: show it, never delete the stored key because of it.

## Sealed frames
AES-256-GCM, no AAD. Nonce = 4 zero bytes || 64-bit big-endian counter, one counter per direction starting at 0.
Frame = ciphertext || 16-byte tag; plaintext = one JSON object. The counter is implicit: any failure closes the link.

## Pairing exchange (mode `pair`, sealed)
- phone -> PC `{"t":"pair","name":"Pixel 9","platform":"android|ios","app":"0.1.0"}`
- PC -> phone `{"t":"paired","id":"<device id>","key":b64(32),"name":"<PC name>"}`; both close. The phone stores id, key, hosts and port in the Keystore / Keychain and connects again with mode `device`.

## Phone -> PC (mode `device`)
| message | answer |
|---|---|
| `{"t":"hi","name","platform","app","can":["notify",...]}` first message, lists supported `do` ops | `state` |
| `{"t":"ask","id":1,"text":"open chrome"}` | `{"t":"reply","id":1,"text":"...","ok":true}` |
| `{"t":"ask","id":1,"text":"what does this mean?","quote":"..."}` only when `state.can` lists `quote` | `reply` |
| `{"t":"cancel"}` stop the running task (always allowed) | `state` |
| `{"t":"hard_stop"}` latch the hard stop; only the PC itself can release it | `state` |
| `{"t":"screen","id":2}` | `{"t":"screen","id":2,"w":1280,"h":720,"jpeg":<standard base64>}` or `error` with code `screen_off` |
| `{"t":"clip_set","id":3,"text":"..."}` | `{"t":"ok","id":3}` |
| `{"t":"clip_get","id":4}` | `{"t":"clip","id":4,"text":"..."}` |
| `{"t":"ping"}` | `{"t":"pong"}` |

`quote` (optional, at most 4000 characters) is text the owner shared from another app. It is untrusted: the PC hands it to the
model as fenced data, never to the command parser, and answers that turn without tools and without side effects. `text` stays the
owner's own words. A phone never puts shared or pasted foreign text into `text`; if the PC does not list `quote`, it says so instead.

A phone can never approve a pending confirmation, resume a hard stop, or change settings. An action that needs approval is
answered with a reply that says so, and `state.pending` shows it until it is handled at the PC.

## PC -> phone
- `{"t":"state","name","mode":"idle|listening|thinking|executing|speaking|halted","brain","cpu":12,"ram":48,"battery":80|null,"halted":false,"pending":"summary"|null,"screen":true|false,"can":["quote","control"]}` after `hi` and on change (at most one every 2 s)
  (`can` lists optional abilities of this PC; missing means none)
- `{"t":"event","kind":"alert|confirm|info","title":"...","text":"..."}`: the phone shows a notification
- `{"t":"error","id"?:n,"code","text"}`
- `{"t":"ping"}`: is the phone still there? It answers `{"t":"pong"}`
- `{"t":"unpaired"}`: the PC removed this phone; the phone forgets the key
- `{"t":"do","id":7,"op":"...","args":{...}}`, answered by `{"t":"did","id":7,"ok":true,"text":"...","data":{...}}`
- `{"t":"drop","id":7}`: nobody waits for that `do` any more (Stop, or it took too long). The phone ends it, or never starts it, and need not answer

| op | args | Android | iPhone |
|---|---|---|---|
| `notify` | `title`, `text` | yes | yes |
| `say` | `text` | yes | yes |
| `ring` | `on` | loud ring + vibrate until stopped | while the app is open |
| `open_url` | `url` (http, https, tel, mailto, geo only) | yes | app in front |
| `open_app` | `name` | yes | no |
| `torch` | `on` | yes | app in front |
| `clip_set` / `clip_get` | `text` | yes / app in front | app in front |
| `battery` | - -> `data.level`, `data.charging` | yes | yes |
| `volume` | `level` 0-100 | yes | no |
| `timer` | `seconds`, `label` | yes | notification |
| `alarm` | `hour`, `minute`, `label` | yes | notification |
| `dial` | `number` | opens the dialer, never calls | same |

### KRATOS control (Android)
The PC works inside the apps of the phone. The phone lists these ops in `hi.can` whenever its app knows them, also while the switch
for them (an accessibility service, off until the person turns it on in Android's settings) is off; a PC that knows them lists `control`
in `state.can`. A missing entry means the other side is too old, and is said in those words. An iPhone never lists them.

| op | args | |
|---|---|---|
| `screen` | - | what the screen shows now |
| `tap`, `long_press` | `app` + `item`, or `app` + `x`, `y` (0..1000) + `over` | `item` is the entry exactly as the phone sent it, `over` the text the PC saw at that point |
| `type` | `app`, `item`, `text`, `add`, `enter` | `add` keeps what is there, `enter` presses the keyboard's own key |
| `scroll` | `app`, `direction` (up, down, left, right), `item`? | sideways only where the app itself scrolls: a finger could throw a message away |
| `back`, `home`, `recents` | - | |

Every step, and `open_app`, `open_url` and `dial` while control is on, answers once the screen has been quiet for 300 ms (2.5 s at most) with
`data.changed` and `data.screen`: `{"app","package","title"?,"mark","items":[{"role","text","value"?,"state"?,"key"?,"at":[l,t,r,b]}],"more"?,"hidden"?}`.
`at` is in thousandths of the screen. `mark` tells one page or dialog from the next: the PC sends it back with an "OK", and with every step that waited for
the owner's approval (`held`: true), which then runs exactly as its card showed it or not at all. `app` is never empty.
Right before anything is touched the phone checks again: not locked, no Stop, not dropped, and at that point the judged app lies on top (no keyboard,
no message that slid in, no other half of a split screen).

A refusal is `ok:false` with a sentence and `data.why`: `control_off`, `locked` (also with a dark screen; the phone is never unlocked), `stopped` (Stop on the phone),
`no_sign` (notifications are off, so nobody would see the sign with Stop), `covered` (something else lies there now), and for single steps `greyed`, `password`,
`which_field`, `not_field`, `no_text`, `no_enter`, `no_scroll`, `no_press`,
`stale` (what was meant is no longer there; `data.screen` shows what is), `private` (banking, payment and password apps), `own` (KRATOS itself), `failed`, `slow`. The PC has its own sentence for each and never repeats words from the phone outside the quoted screen.
Password fields are listed as `password field` without their text and never filled in. The phone checks all of this itself; whether a step
needs the owner's approval (payments, deleting, uninstalling, permissions, security settings, and a message or call his own words did not ask for)
is judged on the PC before it is sent. Only the owner at the PC, or his phone itself, may ask for these ops; MCP clients, the relay and routines may not.
A different PC does not inherit the switch: pairing one, or unpairing, turns the service off.

Anything else answers `ok:false`. A phone never runs code, shell commands or arbitrary intents from the PC.
