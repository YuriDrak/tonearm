# Running the home hub on an Orange Pi 4A (or any ARM64 Linux board)

The hub (`tonearmd`) lets every device find and control the others, even when
they cannot reach each other directly (PROTOCOL.md §16). Audio never goes
through it.

## Hub only (recommended to start)

Build on the desktop, no cross toolchain needed:

```bash
rustup target add aarch64-unknown-linux-musl
cargo build --release -p tonearmd --no-default-features --target aarch64-unknown-linux-musl
scp target/aarch64-unknown-linux-musl/release/tonearmd pi:/tmp/
```

On the board:

```bash
sudo install -m 755 /tmp/tonearmd /usr/local/bin/tonearmd
sudo cp tonearmd.service /etc/systemd/system/   # from packaging/linux/
sudo systemctl enable --now tonearmd
journalctl -u tonearmd | grep "Pairing code"
```

The first start opens a 10-minute pairing window. A code pairs **one**
device; for the next one, open a new window on the running hub:

```bash
sudo systemctl kill -s USR1 tonearmd          # or: pkill -USR1 tonearmd
journalctl -u tonearmd | grep "Pairing code" | tail -1
``` TCP port 47130 must be reachable on the LAN; mDNS (UDP 5353) lets
devices find the hub automatically.

## Hub and player

To also play through the board's audio output, build natively on the board
(it needs ALSA headers):

```bash
sudo apt install build-essential libasound2-dev
cargo build --release -p tonearmd
tonearmd --player --music /srv/music
```

## Without root (user service)

If you cannot use `sudo` on the board, run the hub as your user:

```bash
mkdir -p ~/.local/bin ~/.config/systemd/user
cp tonearmd ~/.local/bin/
# unit: ExecStart=%h/.local/bin/tonearmd, WantedBy=default.target
systemctl --user enable --now tonearmd
loginctl enable-linger        # keep it running after logout and start it at boot
systemctl --user kill -s USR1 tonearmd && journalctl --user -u tonearmd | grep "Pairing code" | tail -1
```
