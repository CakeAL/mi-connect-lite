# mi-connect-lite

> **Unofficial.** This is an independent interoperability project. It is not
> affiliated with, endorsed by, or supported by Xiaomi. It is not a redistribution
> of their software: no vendor binary, capture, credential or asset is included
> here, and every protocol fact was derived from observing traffic on hardware the
> author owns.
>
> The pairing half of the protocol is deliberately *not* reverse engineered into a
> bypass. It is implemented as a standard CPace client that a user can join, which
> keeps the trust decision where it belongs — with the device owner.

A minimal Rust reimplementation of Xiaomi's **HyperConnect (`lyra`)** protocol, so a Mac can
receive files from a Xiaomi phone's native share sheet, send files back, and share the
clipboard — without running the Electron `小米互联服务.app`.

The vendor app is ~24% CPU on this machine and 99% of that is Electron's GPU/renderer
processes; the native protocol stack itself costs 0.4%. This project rebuilds the protocol
in Rust so the whole thing can live in a background daemon.

## Status

| Milestone | Scope | State |
| --- | --- | --- |
| M0 | workspace scaffold | done |
| M1 | `mc-proto`: device ids, discovery naming, trust levels, packet vocabulary | done |
| M2 | `mc-discovery`: browse and advertise `_lyra-mdns._udp` | done; advert can be rebadged from a captured peer |
| M3 | `mc-identity`: account, tokens, DM session, weaver KDF, CPace | primitives and relay tested. Phone pairing incomplete |
| M4 | `mc-transport`: KCP, envelope, ARQ, reassembly, endpoint, live session | plaintext greeting and keepalives observed on a phone. Encrypted session incomplete |
| M5 | `mc-channel`: channel lifecycle and ids | service announcement observed. Authenticated channel open incomplete |
| M6 | `mc-express`: receive a file from the phone | TCP framing verified against a complete capture. AES-GCM decoder accepts a negotiated key. Live file receive pending |
| M7 | `mc-daemon`: config, launchd agent, `serve` | launchd scaffold runs discovery. Transfer handling pending |
| M8 | `mc-express`: send files to the phone | pending authenticated channel and transfer negotiation |
| M9 | `mc-clipboard`: cross-device clipboard sync | topic identified. Clipboard transport and macOS integration pending |
| M10 | `mc-hyperconnect`: transitional vendor-SDK backend | phone → Mac receive verified with a real phone (photos + a 250 MB video, no Electron, host logged out); send and launchd soak pending |

## Layout

```
crates/
  mc-proto/       pure wire codecs, no I/O
  mc-discovery/   mDNS `_lyra-mdns._udp` browse + advertise
  mc-identity/    device identity and trust material
  mc-transport/   UDP/KCP link, reliable delivery, envelope and reassembly
  mc-channel/     service channel lifecycle
  mc-express/     file transfer
  mc-clipboard/   universalClipboard bridge
  mc-ble/         CoreBluetooth scanning of FC66 advertisements
  mc-hyperconnect/ transitional backend: supervises the vendor Node-API addon
  mc-daemon/      the `mcl` binary
```

## Build

```sh
cargo build --workspace
cargo test --workspace
./target/debug/mcl crates
./target/debug/mcl did Gis8TVpr
./target/debug/mcl advertise --did 0F1E2D3C   # in one shell
./target/debug/mcl discover --seconds 6       # in another
./target/debug/mcl account                    # redacted account material
./target/debug/mcl tokens                     # service tokens cached by the app
./target/debug/mcl passport miclaw            # dry-run the token exchange
./target/debug/mcl dm-probe                   # TLS handshake with the relay
./target/debug/mcl kcp <hex>                  # decode a captured link datagram
./target/debug/mcl pcap capture.pcap          # summarise a KCP capture
./target/debug/mcl express-records stream.bin # inspect the reassembled Express TCP stream
./target/debug/mcl probe-link                 # send a keepalive to a live phone
./target/debug/mcl config --init              # write ~/.config/mcl/config.toml
./target/debug/mcl serve --once               # one discovery pass
./target/debug/mcl install                    # install the launchd agent
./target/debug/mcl bind --really --listen 30  # mint a token, bind, read messages
./target/debug/mcl doctor                     # check the vendor-SDK backend
./target/debug/mcl devices                    # phones the backend can send to
./target/debug/mcl receive                    # receive through the vendor SDK
./target/debug/mcl send --to <device-id> FILE # send through the vendor SDK
```

The `doctor`/`devices`/`receive`/`accept`/`send` commands use the installed
`小米互联服务.app` through a small Node bridge while the Rust protocol stack is
still being finished. Receiving is verified end to end with a real phone and no
Electron process; the host runs logged out, and the occasional macOS keychain
prompt can be denied without affecting file transfers. They are documented in
[`docs/hyperconnect-addon-backend.md`](docs/hyperconnect-addon-backend.md); the
same document records what still needs a real phone to verify.

## Research

- [Current interoperability evidence and remaining work](docs/next-steps.md).

- [`docs/exploration-report.md`](docs/exploration-report.md) — local reverse-engineering of the
  installed app: which protocol stack macOS actually uses, the `CoreBluetooth` advertising
  constraint, the log/keychain evidence trail.
- [`docs/research-tandem.md`](docs/research-tandem.md) — the legacy MiShare PC-mode protocol
  (a different stack; useful context on why it is not reachable from macOS).
- [`docs/research-chatgpt.md`](docs/research-chatgpt.md) — prior reverse-engineering notes on
  the same legacy stack.

## License

MIT.
