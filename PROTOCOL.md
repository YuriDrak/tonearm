# PROTOCOL — tonearm remote control, version 1

Status: **draft 1**, 2026-12-09; §16 (hub) added in **draft 2**, 2026-12-10. Normative unless marked *(informative)*.
Codename `tonearm` (rename with the product). The wire identifiers below use the codename and will change together with it before any public release.

This is an **original protocol**. It is not compatible with, derived from or modelled on any vendor's proprietary remote/connect protocol. It uses only public building blocks: DNS-SD/mDNS, WebSocket (RFC 6455), the Noise Protocol Framework, SPAKE2 and JSON.

Key words MUST, SHOULD and MAY are as in RFC 2119.

---

## 1. Model

- An **instance** is one running copy of the app (Android, desktop, headless).
- An instance MAY act as a **player** (it plays audio and owns a playback state), as a **controller** (it sends commands to players and shows their state), or both.
- A **session** is one authenticated, encrypted connection from a controller to a player. A player accepts many sessions at once, and a controller may hold sessions to many players.
- The **player is authoritative** for its own state. Controllers hold replicas that are updated by events.
- **Handoff** moves playback (queue, position, modes) from one player to another. A controller orchestrates it (§9).

```mermaid
flowchart LR
  subgraph phone[Phone instance]
    pc[controller]
    pp[player]
  end
  subgraph desk[Desktop instance]
    dc[controller]
    dp[player]
  end
  pi[Headless player]
  pc -- session --> dp
  pc -- session --> pi
  dc -- session --> pp
  dc -- session --> pi
```

---

## 2. Identity

- Each instance has a long-term **static key pair** (X25519), generated on first start and stored in the platform secret store.
- **Device ID** = the first 10 bytes of `SHA-256(static_public_key)`, encoded as unpadded lowercase RFC 4648 base32 (16 characters). Example: `k3v7q2m4x9tbn6ra`. The ID is self-certifying: a peer that presents a static key whose hash does not match the ID it advertised MUST be rejected.
- **Display name**: user-chosen UTF-8 text, at most 64 bytes, not trusted for security decisions.
- **Pinned peers**: after pairing, each side stores the other's static public key, device ID, display name and **grant** (`control` or `observe`). Only pinned peers can open sessions.

---

## 3. Discovery

### 3.1 mDNS / DNS-SD

A player that has remote control enabled advertises:

| Field | Value |
|---|---|
| Service type | `_tonearm._tcp.local.` |
| Instance name | display name (DNS-SD escaping applies) |
| Port | listening TCP port (default **47130**; any free port is allowed) |
| TXT `pv` | supported protocol majors, comma-separated, e.g. `1` |
| TXT `id` | device ID |
| TXT `ro` | roles: `p` (player), `c` (controller), or `pc` |
| TXT `pw` | `1` while a pairing window is open, else `0` |

- Controllers browse `_tonearm._tcp`. Discovery results are **hints only**: identity is proven by the handshake (§5), never by TXT data.
- Implementations SHOULD browse only while a picker is visible or a session needs reconnecting (battery). On Android this requires holding a Wi-Fi multicast lock.

### 3.2 Manual entry

Users MAY enter `host:port`, or `host` alone (default port). Manual entry is needed when multicast is blocked. After the handshake the device ID is known and is stored with the address.

---

## 4. Transport and framing

- One **WebSocket** connection (RFC 6455) per session, at path `/tonearm/v1`, over plain TCP. Confidentiality and authentication come from Noise (§5), not from TLS, so no certificates are involved.
- Only **binary** WebSocket messages are used. A text message is a protocol error.
- Each WebSocket message carries exactly one **frame**:
  - **Phase A (pre-handshake):** a plaintext JSON object (§4.1, §6.1). At most 4 KiB.
  - **Phase B (handshake):** a raw Noise handshake message (or SPAKE2 message during pairing).
  - **Phase C (transport):** a Noise transport message whose plaintext is one UTF-8 JSON **envelope** (§7). At most **65,535** bytes of ciphertext (the Noise limit), so the plaintext is at most 65,519 bytes. Larger logical payloads MUST be paged (§8.3).
- A receiver MUST close the connection (close code 4002) if a frame fails to decrypt. Noise nonces are implicit and strictly sequential, so replayed or reordered frames always fail.

### 4.1 Hello (Phase A)

Client → server, the first frame:

```json
{"proto":"tonearm-remote","versions":[1],"mode":"session","id":"k3v7q2m4x9tbn6ra","name":"Pixel"}
```

- `mode` is `"session"` (pinned peers, §5) or `"pair"` (§6).
- `versions` lists the protocol **majors** the client supports, in any order.

Server → client:

```json
{"proto":"tonearm-remote","version":1,"id":"7a2kfq0rmx3d9pyt","name":"Living room Pi"}
```

or a rejection, after which the server closes the connection:

```json
{"proto":"tonearm-remote","error":"version_mismatch","versions":[2]}
```

The chosen `version` is the highest major present in both lists. `error` may also be `pairing_closed` (mode `pair` without an open window), `busy` or `rate_limited`.

### 4.2 Versioning rules

- The **major** version changes only for incompatible changes to framing, handshake or envelope semantics.
- Inside a major version:
  - New message types, fields and error codes MAY be added.
  - Receivers MUST ignore unknown fields.
  - Unknown **event** types MUST be ignored.
  - Unknown **request** types MUST be answered with error `unsupported`.
- Optional features are announced as **capabilities** in `session.welcome` (§7.3). A sender MUST NOT use a capability its peer has not announced.

---

## 5. Session handshake (pinned peers)

Noise pattern: **`Noise_XX_25519_ChaChaPoly_BLAKE2s`**, with prologue `"tonearm-remote/1 session"`. The client is the initiator.

1. `-> e`
2. `<- e, ee, s, es`
3. `-> s, se`

After message 2 the client checks that the server's static key hashes to the server's announced ID **and** is pinned. After message 3 the server performs the same checks on the client. On failure the side detecting it closes with 4003 (`unknown_peer`) and MUST NOT send any transport frame.

Handshake payloads are empty. The handshake MUST complete within 10 s, otherwise the connection is closed (4008).

---

## 6. Pairing

Pairing creates the mutual pins. It is possible only while the player has a **pairing window** open. The window is opened explicitly by the user (a button in the UI, or `tonearmd pair` on a headless player), lasts **120 s**, and closes after one success or **3 failed attempts**.

### 6.1 Code pairing (works without a camera, including headless)

1. The player shows a **6-digit code** (uniform random, 000000–999999) on its screen or, for headless players, prints it on the terminal and in the journal.
2. The controller connects with `mode:"pair"`. The user types the code on the controller.
3. **PAKE:** both sides run **SPAKE2**, symmetric mode, over the Ed25519 group, as implemented by RustCrypto `spake2` 0.4 (`start_symmetric`). Password = the 6 ASCII digits. Identity = `"tonearm-remote/1 pair"`. Each side sends its SPAKE2 message as one binary frame, client first. Both derive the shared key `K_pake` (32 bytes).
4. `psk = HKDF-SHA256(ikm = K_pake, salt = "", info = "tonearm-remote/1 psk", L = 32)`.
5. **Noise:** `Noise_XXpsk3_25519_ChaChaPoly_BLAKE2s`, prologue `"tonearm-remote/1 pair"`, with `psk` in position 3. A wrong code yields a different `psk`, so the handshake fails at message 3 (server side) and the attempt counter increments.
6. On success, each side checks the peer's static key against the announced ID, then pins it with grant `control` (the player MAY let the user pick `observe` instead).
7. The connection continues as a normal session (§7). There is no need to reconnect.

Security notes *(informative)*: SPAKE2 means an eavesdropper learns nothing about the code, and an active attacker gets exactly one online guess per attempt. With 3 attempts per window the chance of success is 3/10⁶ per window. Binding the PAKE key into Noise as a PSK authenticates the static keys exchanged by Noise.

### 6.2 QR pairing (optional capability `pair.qr`)

The player MAY show a QR code containing:

```text
tonearm://pair?v=1&h=<host>&p=<port>&id=<device id>&k=<base64url 32-byte static public key>&s=<base64url 16-byte one-time secret>
```

The controller connects with `mode:"pair"` and `"pake":"none"` in the hello, then skips the SPAKE2 exchange, with `psk = HKDF-SHA256(ikm = s, salt = "", info = "tonearm-remote/1 qr psk", L = 32)`. It MUST verify that the player's Noise static key equals `k`. The secret is single-use and expires with the window.

### 6.3 Unpairing

Either side MAY delete its pin at any time. A player that removes a pin MUST close every open session with that peer (4003). The peer learns of it at the next handshake.

---

## 7. Envelope and messages

Every Phase C plaintext is one JSON object:

```json
{"k":"req","id":17,"t":"player.seek","b":{"position_ms":61000}}
```

| Field | Meaning |
|---|---|
| `k` | kind: `req` (request), `res` (success response), `err` (error response), `evt` (event) |
| `id` | request ID, unsigned 53-bit; required for `req`, `res` and `err`; chosen by the requester, unique per session |
| `t` | message type, dotted lowercase; required for `req` and `evt` |
| `b` | body object; MAY be omitted when empty |

- Every `req` gets exactly one `res` or `err` with the same `id`, within **10 s**. A requester MAY treat a missing response as `timeout`.
- Requests are processed in order of arrival per session.

### 7.1 Errors

```json
{"k":"err","id":17,"b":{"code":"conflict","message":"queue version is 42","retry_after_ms":null}}
```

| Code | Meaning |
|---|---|
| `bad_request` | malformed body or invalid values |
| `unsupported` | unknown request type or capability not announced |
| `forbidden` | the peer's grant does not allow it (`observe` sending commands) |
| `not_found` | the referenced item or device does not exist |
| `conflict` | the `if_version` precondition failed |
| `unavailable` | media cannot be resolved on this player |
| `busy` | a conflicting operation is running (e.g. a transfer) |
| `rate_limited` | too many requests; see `retry_after_ms` |
| `timeout` | (local only) no response arrived |
| `internal` | unexpected failure; the session stays usable |

The `message` field is human-readable English for logs, not for UI display.

### 7.2 WebSocket close codes

| Code | Meaning |
|---|---|
| 1000 | normal close |
| 4000 | protocol error (unexpected frame, text frame, bad JSON) |
| 4001 | version mismatch |
| 4002 | decryption failure |
| 4003 | unknown or unpinned peer, or pairing failed |
| 4004 | pairing window closed or attempts exhausted |
| 4008 | handshake timeout or keepalive timeout |
| 4009 | server shutting down |

### 7.3 Session start

Immediately after the handshake, the **server** sends:

```json
{"k":"evt","t":"session.welcome","b":{
  "device":{"id":"7a2k…","name":"Living room Pi","kind":"headless","roles":["player"]},
  "grant":"control",
  "capabilities":["queue.edit","transfer","volume","seek","speed","pair.qr"],
  "server_time_ms":1765290000123}}
```

`kind` is one of `phone`, `tablet`, `tv`, `car`, `desktop`, `headless` or `other`.

The client then usually sends `state.subscribe` (§8.1).

### 7.4 Keepalive and clock

- Either side MAY send `sys.ping` (body `{"t0":<sender clock ms>}`). The response is `{"t0":…,"t1":<receiver clock ms>}`.
- Clients SHOULD ping every **15 s** and close with 4008 after **45 s** without any received frame.
- A client estimates `offset = t1 − (t0 + rtt/2)` and keeps the estimate with the smallest RTT from the last 8 samples. The offset is used for position extrapolation (§8.2).

---

## 8. Shared state

### 8.1 Subscription

`state.subscribe` request, body `{"since":<state_version or null>,"queue_page_size":200}`.

Response body `{"state":PlayerState}`. If `since` equals the current version, `state` MAY be omitted. After the response the player streams `state.changed` events. Queue contents follow in `queue.page` events (§8.3) when the client has no current copy.

`state.unsubscribe` stops the events.

### 8.2 PlayerState

```json
{
  "version": 1043,
  "playback": "playing",
  "position": {"ms": 61000, "at_ms": 1765290000123, "rate": 1.0},
  "volume": 0.62, "muted": false,
  "shuffle": false, "repeat": "all",
  "speed": 1.0,
  "current": {"index": 7, "item": QueueItem},
  "queue": {"version": 311, "length": 245},
  "output": {"name": "USB DAC", "kind": "usb"},
  "renderer": null
}
```

| Field | Type / values |
|---|---|
| `version` | u64, incremented on **every** state change, including position jumps (seek), but not on normal position progress |
| `playback` | `stopped`, `paused`, `playing` or `buffering` |
| `position` | Anchor: the position was `ms` at the player's clock `at_ms`, advancing at `rate` × real time while `playing` (`rate` = speed; 0 when not playing). A controller computes `now_pos = ms + (local_now + offset − at_ms) × rate`, clamped to the duration. The player SHOULD emit a fresh anchor on seek, speed change, play/pause and drift > 250 ms. |
| `volume` | 0.0–1.0, the player's own volume (software or device) |
| `repeat` | `off`, `all` or `one` |
| `current` | null when the queue is empty |
| `queue.version` | u64, changes on any queue edit |
| `renderer` | non-null when this player is itself casting to a renderer (§11): `{"kind":"chromecast","name":"…"}` |

`state.changed` event body: `{"version":N,"base":M,"set":{…partial PlayerState…}}`. `set` replaces each top-level field listed; nested objects are replaced whole. If `base` ≠ the client's version, the client MUST re-subscribe with `since:null`.

### 8.3 Queue

**QueueItem:**

```json
{
  "uid": "q-01HF8Y2…",
  "media": MediaRef,
  "meta": {"title":"…","artist":"…","album":"…","duration_ms":245000,"art":"<opaque art key>"},
  "origin": "user" | "radio" | "smartflow"
}
```

- `uid` is stable for the item's lifetime in that queue, so duplicate tracks stay distinguishable. Edits refer to `uid`, never to index alone.
- **Paging:** a page is `{"version":Q,"offset":0,"items":[…],"total":245}`. It is the response to `queue.get` (`{"offset":0,"limit":200}`), and also arrives as `queue.page` events sent consecutively after a subscribe without a current copy. A player MUST return fewer than `limit` items when needed to keep the frame within the size limit (§4). Clients continue from `offset + items.len()`.
- **Deltas:** event `queue.changed`, body `{"version":Q,"base":P,"ops":[Op…]}` where Op is one of:
  - `{"op":"insert","at":<index>,"items":[QueueItem…]}`
  - `{"op":"remove","uids":[…]}`
  - `{"op":"move","uid":"…","to":<index>}`
  - `{"op":"clear"}`
  - `{"op":"reset"}` — the client must re-fetch pages. A player MUST send `reset` instead of the real ops when a `queue.changed` event would exceed the frame limit (e.g. a large insert).
- Shuffle: a player MAY send the queue in **play order** (shuffled) and expose the original order only through `queue.get` with `"order":"original"` (capability `queue.original_order`).

**MediaRef**, i.e. how a player resolves an item it did not create:

```json
{"source":{"kind":"subsonic","server":"<server key>"},"id":"<provider item id>","hint":{"path":"…","isrc":"…","mbid":"…"}}
```

- `server` key = lowercase hex of the first 8 bytes of `SHA-256(normalised base URL or share path)`. It never contains credentials.
- `kind` is `local`, `smb`, `webdav`, `subsonic`, `jellyfin`, `emby`, `plex`, `kodi`, `audiobookshelf`, `gdrive`, `onedrive`, `dropbox`, `box`, `pcloud`, `radio` or `x-…` (private).
- A player resolves a ref against its own providers by (`kind`, `server`, `id`). If that fails it MAY fall back to the `hint` fields (MusicBrainz ID, ISRC, path). An unresolvable item is kept in the queue with `meta.unavailable:true` and is skipped during playback.

### 8.4 Art

`art.get` request, body `{"key":"…","max_px":512}`. Response `{"mime":"image/jpeg","data":"<base64>"}`. The image MUST fit in one frame, so the player scales it down as needed. Capability `art`.

---

## 9. Commands (requests)

Requests that change state are allowed only with grant `control`. With `observe` they fail with `forbidden`.

| Type | Body | Notes |
|---|---|---|
| `player.play` | `{}` | resume, or start at the current index |
| `player.pause` | `{}` | |
| `player.toggle` | `{}` | |
| `player.stop` | `{}` | |
| `player.next` / `player.previous` | `{}` | `previous` follows the player's own "rewind first" setting |
| `player.seek` | `{"position_ms":n}` or `{"delta_ms":n}` | capability `seek` |
| `player.jump` | `{"uid":"…"}` | play that queue item |
| `player.start` | `{"index":n,"position_ms":n}` | play the item at `index` from `position_ms` |
| `player.set_volume` | `{"volume":0.0–1.0}` or `{"delta":±x}` | capability `volume` |
| `player.set_muted` | `{"muted":bool}` | |
| `player.set_shuffle` | `{"shuffle":bool}` | |
| `player.set_repeat` | `{"repeat":"off"\|"all"\|"one"}` | |
| `player.set_speed` | `{"speed":0.25–4.0}` | capability `speed` |
| `queue.insert` | `{"at":"next"\|"end"\|index,"items":[{media,meta}…],"if_version":Q?}` | capability `queue.edit`; player assigns `uid`s, returned in the response |
| `queue.remove` | `{"uids":[…],"if_version":Q?}` | |
| `queue.move` | `{"uid":"…","to":index,"if_version":Q?}` | |
| `queue.clear` | `{"if_version":Q?}` | |
| `queue.replace` | `{"items":[…],"start_index":i,"position_ms":n,"play":bool,"transfer_id":"…"?}` | replace the queue with `items` (the first chunk; append the rest with `queue.insert at:"end"`). `start_index` < `items.len()`. Response `{"uids":[…],"unresolved":[uids]}`. |
| `queue.get` | `{"offset":n,"limit":m,"order":"play"\|"original"}` | response is a page |
| `transfer.prepare` | see §10 | capability `transfer` |
| `transfer.commit` / `transfer.abort` | see §10 | |
| `device.info` | `{}` | returns the `session.welcome` device object |

`if_version` gives optimistic concurrency between multiple controllers. On mismatch the result is `conflict` and the response body carries the current `version`.

Rate limit: a player MAY reject more than **20 requests/s** per session with `rate_limited`.

---

## 10. Handoff (transfer)

Goal: move playback from **source** player S to **target** player T without the user hearing a gap or both devices playing for long. The controller C holds sessions to both S and T. C may be the same instance as S or T, using a loopback session or direct internal calls.

```mermaid
sequenceDiagram
  participant C as Controller
  participant S as Source player
  participant T as Target player
  C->>S: transfer.prepare {transfer_id, role:"source"}
  S-->>C: res {state, queue_total}
  Note over S: S freezes queue edits (busy) for up to 30 s
  loop pages
    C->>S: queue.get {offset, limit}
    S-->>C: res page
  end
  C->>T: queue.replace {first chunk, play:false, transfer_id}
  T-->>C: res {uids, unresolved}
  C->>T: queue.insert {at:"end", next chunk} (repeat)
  C->>T: transfer.commit {transfer_id, role:"target", start_index, position_ms}
  T-->>C: res {playing_at_ms}
  C->>S: transfer.commit {transfer_id, role:"source", action:"pause"}
  S-->>C: res {}
```

Rules:

1. `transfer.prepare` (`{"transfer_id","role":"source"}`) on S returns `{"state":PlayerState,"queue_total":n}`. C then reads the items with `queue.get` pages (reads are allowed during the freeze). S answers `busy` to queue **edits** from other sessions until commit, abort or a 30 s timeout.
2. C sends `queue.replace` (first chunk, `play:false`, `transfer_id`) to T, then appends the remaining items with `queue.insert at:"end"`. Every request respects the frame limit.
3. `transfer.commit` on T (`{"transfer_id","role":"target","start_index":i,"position_ms":p,"play":bool,"start_at_ms":t?}`) starts playback (or, with `play:false` because S was paused, only positions it) at the source's current item. `p` is extrapolated from S's position anchor at the moment of the commit. `start_at_ms` (best effort) is an agreed player-clock time. T fades in and replies `{"playing_at_ms":…}` once audio is flowing or buffering has started.
4. Only after T confirms does C commit on S, with `action` = `pause` (default), `stop`, or `none` (keep both playing; party mode).
5. If any step fails, C sends `transfer.abort` (`{"transfer_id","role","restore":bool}`) to both. S unfreezes and keeps playing. T clears the queue it replaced under this `transfer_id` when `restore` is true.
6. Items T cannot resolve are returned in `unresolved`. C SHOULD warn the user before commit when the **current** item is unresolved.
7. `transfer_id` is a random 128-bit value (base32). Repeating a step with the same `transfer_id` is idempotent.

Pull handoff ("play here"): the controller is also T and orchestrates against S with T = itself. No extra messages are needed.

---

## 11. Device list

The global device list is built **by each controller**. It merges:

1. mDNS results (§3.1), giving reachable instances;
2. pinned peers (from storage), giving known instances, possibly offline;
3. live sessions, giving state and grant.

A controller shows each entry with: name, kind, online/offline, paired/unpaired, playback summary, and "active" (the player the user last controlled). Players additionally report who is controlling them through the event `session.peers`, body `{"peers":[{"id","name","grant"}]}` (capability `peers`), so a player's own UI can show "controlled by …".

Renderers such as Chromecast or UPnP are **not** part of this protocol. A player that is casting reports it in `PlayerState.renderer`, and controllers show it as "Pi → Kitchen speaker".

---

## 12. Errors and robustness

- **Reconnect:** controllers reconnect with exponential backoff (1 s, 2 s, 4 s … capped at 30 s, ±20 % jitter), then `state.subscribe{since:last_version}`. Players keep no per-controller state except the pins.
- **Malformed input:** invalid JSON or a missing required field in a request is answered with `err bad_request`, and the session stays open. Invalid JSON in an event, or a wrong `k`, closes the connection with 4000.
- **Limits:**
  - at most **32** concurrent sessions per player;
  - at most **4** unauthenticated connections in handshake at once;
  - pairing attempts: 3 per window;
  - frame limits as in §4.
- **Clock skew:** never trust a peer's absolute time for anything except position display. Timeouts use local monotonic clocks.

---

## 13. Security considerations *(informative)*

- No unauthenticated control surface exists: before Noise completes, only `hello` is parsed.
- Forward secrecy comes from ephemeral X25519 keys in every handshake.
- Device IDs are hashes of static keys, so a spoofed mDNS advertisement cannot impersonate a pinned peer.
- The 6-digit code is safe against offline guessing because of SPAKE2. Online guessing is limited by the attempt counter and the window lifetime.
- The `observe` grant allows read-only dashboards.
- Metadata leaks through mDNS (display name, device ID, whether a pairing window is open). Users can disable advertising and use manual entry.
- Players SHOULD bind the listener only to LAN interfaces, and MAY restrict it to RFC 1918/4193 source addresses.

---

## 14. Conformance tests

`crates/tonearm-remote/tests/` contains executable checks for:

- version negotiation and mismatch;
- code pairing success, wrong code, attempts exhausted, window closed;
- pinned session success, and rejection of unknown keys and ID/key mismatch;
- request/response correlation, `unsupported`, `forbidden`, `conflict`;
- state deltas with `base` mismatch leading to a resubscribe;
- queue paging and ops;
- position extrapolation;
- handoff success and abort;
- keepalive timeout.

---

## 14a. Changes from earlier drafts

None. This is draft 1.

## 15. Open points for draft 2 *(informative)*

- An audio **relay** capability, so a target can stream an item it cannot resolve directly from the source. Needed for local files that exist only on the source device. (§16's relay carries control traffic only.)
- A browser-based controller. It needs a JS SPAKE2 compatible with `spake2` 0.4 symmetric mode, or a different PAKE for the web.
- Synchronised multi-room playback. This is out of scope; `start_at_ms` is best effort only.

---

## 16. Hub *(draft 2)*

A **hub** is an always-on instance (typically a small home server) that helps the other instances find and reach each other. It never becomes authoritative for a player's state and never carries audio.

### 16.1 Role and pairing

- A hub announces role `hub` in `session.welcome` (`device.roles`) and capability `hub`. Its mDNS TXT `ro` contains `h`.
- Devices pair with a hub exactly like with a player (§6). The hub pins each device with grant `control`. Only pinned devices may use §16.2–§16.5.

### 16.2 Registration (uplink)

A device that wants to be reachable through the hub keeps **one** session open to it (its *uplink*) and sends:

`hub.register`, body `{"roles":["player","controller"],"relay":true,"addrs":["192.168.1.20:47130"]}`

- `relay`: the device accepts relayed sessions (§16.5). `addrs`: optional direct addresses (hints, like mDNS).
- Response `{}`. While the uplink is open the device is **online**. A second `hub.register` from the same device on another session replaces the first; the hub closes the old session with 4009.
- On disconnect the device reconnects with the backoff of §12.

### 16.3 State cache

A registered player MAY share its state: `hub.state`, body `{"state":PlayerState}` (§8.2). It SHOULD send it on track, playback, volume or mode changes, at most once per second otherwise. The hub keeps the last state per device in memory and MAY drop it when the device goes offline.

### 16.4 Registry

`hub.devices` → `{"devices":[Entry…]}` where Entry is

```json
{"id":"k3v7q2m4x9tbn6ra","name":"Desk","kind":"desktop","roles":["player","controller"],
 "online":true,"relay":true,"last_seen_ms":1765290000123,"addrs":["192.168.1.20:47130"],
 "state":PlayerState|null}
```

- Only devices pinned at the hub are listed (the hub itself is not).
- `hub.subscribe` (body `{}`) makes the hub send `hub.devices_changed`, body `{"devices":[Entry…]}`, whenever an entry changes (registration, disconnect, state). Events are coalesced to at most 4 per second.

### 16.4a Unpairing at the hub

`hub.forget`, body `{"id":"<device id>"}`, response `{}`: the hub deletes its pin of that device and its registry entry, and closes its sessions with 4003 (§6.3). Any paired device with the `control` grant may send it, about another device (removing it from the home) or about itself (leaving the hub). Unknown ids are not an error.

Addresses in `hub.register` are hints for direct connections. A device listening on every interface advertises `0.0.0.0:port`; the hub replaces an unspecified IP (and a loopback IP from a remote device) with the IP the uplink connects from, keeping the port, and drops unspecified addresses it cannot resolve.

### 16.5 Relay

A controller that cannot reach a device directly asks the hub to bridge a session:

1. Controller → hub: `hub.relay.open`, body `{"to":"<device id>"}`. The hub checks that the target is online with `relay:true`; otherwise `unavailable`.
2. The hub creates relay `R` with two random single-use tokens (128 bits, base32). It sends `hub.relay.incoming`, body `{"relay":"R","token":"Tt","from":"<controller id>"}`, on the target's uplink, and answers the controller `{"relay":"R","token":"Tc"}`.
3. Both open a WebSocket to the hub at `/tonearm/v1/relay/R?t=<token>`. The hub rejects unknown or reused tokens (HTTP 404) and relays that are not joined within **10 s**.
4. Once both ends are connected, the hub forwards every binary message unchanged in both directions until either side closes; then it closes the other side with the same code.
5. Over the bridged connection the controller runs the client side of §4–§5 and the target the server side, **end to end**: the hub sees only the plaintext `hello` and Noise ciphertext. The target applies its own pinning rules; `from` is only a hint.

Limits: at most 8 open relays per target and 4 pending relay requests per controller; excess requests get `busy`.

### 16.6 Security considerations *(informative)*

- The hub learns who talks to whom and when, and the state that players choose to share via `hub.state`. It cannot read or alter relayed sessions.
- A compromised hub can deny service (refuse relays, drop the registry) but cannot impersonate a device: identities are proven end to end.

---

## 17. Sharing servers between the owner's devices *(draft 2)*

A device can give another of the owner's devices the settings of a media server it uses, so that device can stream from the server itself (for example: Navidrome is set up on the phone but not on the computer).

`sources.share`, body `{"sources":[Shared…]}`, response `{"added":n}`, where

```json
{"kind":"subsonic"|"jellyfin","name":"Home","config":{…provider config…},"secret":"…"|null}
```

- **Requirements.** The receiver announces the capability `sources.share`. The sender needs the `control` grant. The request travels inside the end-to-end encrypted session (§5), relayed through the hub or not; the hub never sees it.
- **Credentials.** `secret` is the credential the sender stores: the password for Subsonic, or the access token for Jellyfin. The receiver keeps it in its own secret store.
- **Matching.** A server the receiver already has (the same `kind` and server key, §8.3) is updated, not duplicated.
- **What the receiver does.** It syncs the new servers in the background. After that, queue items from those servers resolve on the receiver (§10 handoff) and stream directly from the server.
- **Consent.** Sharing is always an explicit user action on the sender. The receiver shows that a server was added and by whom.
- **Limits.** The receiver must reach the server at the URL in `config`. A server that only the sender can reach (VPN on the phone, localhost on the phone) will not work on the receiver. Revoking access means changing the password or token on the server: removing the source on the receiver deletes its copy only.

