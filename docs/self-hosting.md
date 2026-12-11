# Self-hosting the hub

`tonearmd` is the optional **home hub**: a small always-on daemon that lets your Tonearm devices find
and control each other, even when they cannot reach each other directly. For example, the phone may
be on another subnet or on mobile data through a VPN. It is described in PROTOCOL.md §16.

- **No music goes through it.** Devices stream from your Navidrome or Jellyfin server (or local
  files) themselves; the hub only relays control messages, end-to-end encrypted.
- **It is optional.** Devices on the same LAN can pair and control each other directly.
- **It is light.** A ~3 MB static binary that uses about 2 MB of RAM. It runs on a Raspberry Pi,
  an Orange Pi, a NAS, a VPS or any Linux box.

## 1. Install

Pick one of the three methods.

### A. Docker (any Linux host)

From a clone of the repository:

```bash
docker compose -f packaging/docker/compose.yaml up -d --build
```

The compose file uses **host networking**:
- phones and computers can find the hub on the LAN (mDNS);
- the pairing instructions show the machine's real address.

State (identity, paired devices) lives in the `tonearmd-data` volume.

Without Compose:

```bash
docker build -f packaging/docker/Dockerfile -t tonearmd .
docker run -d --name tonearmd --network host -v tonearmd-data:/data --restart unless-stopped tonearmd
```

**Docker Desktop (macOS, Windows)** has no host networking:
1. Publish the port with `-p 47130:47130`.
2. Set `-e TONEARMD_DISCOVERY=0`.
3. Set `-e TONEARMD_ADDRESS=<the host's LAN IP>:47130`, so the pairing instructions show an
   address your devices can reach.

Devices then pair by address; they will not find the hub on their own.

> The image is a static binary in an empty (`scratch`) image running as UID 10001. For a bind
> mount instead of a named volume, `chown 10001:10001` the host directory first.

### B. Binary with systemd (Raspberry Pi, Orange Pi, Debian, Ubuntu…)

Download the static binary for your machine from the
[latest release](https://github.com/YuriDrak/tonearm/releases/latest):
`tonearmd-<version>-aarch64-linux` for ARM64 boards, or `tonearmd-<version>-x86_64-linux` for
x86-64. Check it against `SHA256SUMS`, then rename it to `tonearmd`.

Or build it on any machine with Rust (1.93 or newer). No C toolchain is needed:

```bash
# For an ARM64 board:
rustup target add aarch64-unknown-linux-musl
cargo build --release -p tonearmd --no-default-features --target aarch64-unknown-linux-musl
# For an x86-64 server: --target x86_64-unknown-linux-musl
```

Copy `target/<target>/release/tonearmd` to the server, then install it there:

```bash
sudo install -m 755 tonearmd /usr/local/bin/tonearmd
sudo cp packaging/linux/tonearmd.service /etc/systemd/system/
sudo systemctl enable --now tonearmd
```

The unit runs the hub as a sandboxed dynamic user, with its state in `/var/lib/tonearmd`.

**Without root:**

```bash
mkdir -p ~/.local/bin ~/.config/systemd/user
cp tonearmd ~/.local/bin/
cat > ~/.config/systemd/user/tonearmd.service <<'UNIT'
[Unit]
Description=Tonearm home hub
[Service]
ExecStart=%h/.local/bin/tonearmd
Restart=on-failure
[Install]
WantedBy=default.target
UNIT
systemctl --user enable --now tonearmd
loginctl enable-linger   # keep it running after logout, start at boot
```

### C. Run it by hand

```bash
cargo run --release -p tonearmd --no-default-features
```

## 2. Pair your devices

Each device pairs once with the hub, using a 6-digit code. A code is valid for 10 minutes and pairs
**one** device. The first start of the hub opens a window by itself; after that, ask the running hub
for a new code:

| Install | Command |
|---|---|
| Docker Compose | `docker compose -f packaging/docker/compose.yaml exec tonearmd /tonearmd pair` |
| Docker | `docker exec tonearmd /tonearmd pair` |
| systemd (system) | `sudo tonearmd pair` |
| systemd (user) or by hand | `tonearmd pair` |

It prints the code, how long it is valid, and the address to enter:

```text
Pairing code: 123 456
Valid for 10 minutes; it pairs one device.
On the device: Devices → Pair by address → 192.168.1.20:47130, then this code.
```

Then enter the address and code on each device:

- **Android:** Settings → Devices → **Pair by address**.
- **Desktop:** Devices → **Pair with a device or hub**.

Once paired, the device registers with the hub and shows every other device in the home. **Control**
and **Play there** work directly, or through the hub when a device cannot be reached directly.

`tonearmd pair 30` keeps the window open for 30 minutes (1 to 60). The command talks to the running
hub through a private socket in its data directory (`control.sock`, owner-only). The code is not
written to the system log.

## 3. Manage it

```bash
tonearmd status          # running? port, data directory, devices online
tonearmd devices         # paired devices: id, name, online, address
tonearmd forget <id>     # remove a device; it must pair again
```

(Prefix with `sudo`, `docker exec tonearmd /…`, etc., as in the pairing table.) A device can also be
removed from any paired app: Devices → **Remove from hub**.

## 4. Configuration

Every option is a flag or an environment variable:

| Flag | Variable | Default | Meaning |
|---|---|---|---|
| `--data-dir DIR` | `TONEARMD_DATA_DIR` | `$XDG_DATA_HOME/tonearmd` (`/var/lib/tonearmd` under systemd, `/data` in Docker) | identity, paired devices, control socket |
| `--name NAME` | `TONEARMD_NAME` | the host name | the name devices show |
| `--port PORT` | `TONEARMD_PORT` | `47130` | TCP port for devices |
| `--no-discovery` | `TONEARMD_DISCOVERY=0` | on | advertise on the LAN with mDNS |
| | `TONEARMD_ADDRESS` | LAN IP and port | the address shown in pairing instructions |
| `--pair [MIN]` | | | open a pairing window at start |
| | `RUST_LOG` | `info` | log level (`warn`, `debug`…) |

**Network:**
- Devices must reach TCP **47130** on the hub. The hub needs no outbound connections.
- mDNS uses UDP 5353 on the LAN; without it, devices pair by address.

## 5. Remote access and security

- **Pairing.** It uses a short code with SPAKE2, and sessions are Noise-encrypted end to end. The
  hub relays devices' sessions without being able to read them.
- **Use a VPN to reach home.** WireGuard or Tailscale are good choices. Do not expose port 47130 to
  the internet; nothing in the protocol needs it.
- **Keep the data directory private.** It holds the hub's private key and its list of paired
  devices.
- **Back up and restore.** Back up the data directory (or the Docker volume). Restoring it keeps
  every pairing.

## 6. Hub and player

`tonearmd --player` also plays through the machine's audio output, so the hub can be a speaker in
the room. It is controllable like any device, and **Play there** moves your queue to it.
- It needs the full build, with ALSA development headers on the machine
  (`sudo apt install build-essential libasound2-dev`, then `cargo build --release -p tonearmd`).
- `--music DIR` adds a library folder.
- To stream from your server, use **Share my servers** from another device's Devices page
  (PROTOCOL.md §17).

## 7. Updating

Replace the binary and restart, or `docker compose … up -d --build` after `git pull`. The data
directory format is kept across versions.

## Troubleshooting

- **The device cannot find the hub.** Pair by address. mDNS does not cross subnets or VLANs, and
  Docker without host networking does not advertise.
- **`tonearmd pair` says "no running hub found".**
  - The hub is not running: check `systemctl status tonearmd` or `docker ps`.
  - It runs with another data directory: pass `--data-dir`.
- **"permission denied".** Run the command as the hub's user, or with `sudo`.
- **Pairing fails at once.**
  - The code was already used, or expired: run `tonearmd pair` again.
  - Check the device can reach `address:47130`.
