# Security Policy

Akuku is an early-stage, solo-maintained open-source project. If you find a security vulnerability, please report it privately so it can be fixed before public disclosure.

## Supported Versions

Only the latest published release receives security fixes, along with the `main` branch for the phone web page (`src/phone.html`) served through GitHub Pages.

| Version | Supported |
| --- | --- |
| Latest release (currently `0.8.0`) | Yes |
| Earlier releases | No |

## Reporting a Vulnerability

Please report vulnerabilities privately using GitHub's private vulnerability reporting form:

https://github.com/Filiposki54/akuku/security/advisories/new

Please do **not** open a public GitHub issue, pull request, or discussion for an unpatched security vulnerability.

To help reproduce and assess the issue, include:

- The Akuku version, operating system, and phone/browser version (if applicable).
- The affected component or file path.
- Clear step-by-step reproduction instructions or a minimal proof of concept.
- A short description of the security impact (who can exploit it and from where).
- Any suggested fix or mitigation, if you have one.

## What to Expect

Akuku is maintained by one person on a best-effort basis:

- There is no guaranteed response or fix SLA, though reports are reviewed as time permits.
- There is no bug bounty program, monetary reward, or formal security certification.
- Confirmed reports will be fixed and released before public disclosure, with credit in the advisory if you wish.

## Scope

### In Scope

Security issues in Akuku's own code and packaging, including:

- **Pairing and authentication:** QR code pairing flow, pairing tokens, trust-on-first-use (TOFU) certificate fingerprint checks, and pairing reset (`src/setup.rs`, `src/shared.rs`, `src/server.rs`, `src/rtc.rs`, `src/phone.html`).
- **Cryptography and TLS/DTLS:** certificate generation and renewal, TLS/DTLS configuration, and token verification (`src/crypto.rs`, `src/setup.rs`, `src/server.rs`, `src/rtc.rs`).
- **Local HTTP/WebSocket server:** origin validation, authentication, connection/message limits, and denial-of-service risks from peers on the same local network (`src/server.rs`).
- **WebRTC and media decoding:** direct UDP WebRTC data channel, ICE/STUN handling, replay protection, and handling of untrusted video/audio payloads (`src/rtc.rs`, `src/output.rs`, `src/audio.rs`).
- **USB and local command execution:** `adb`, `scrcpy`, iPhone Personal Hotspot handling, and local IPC/FIFO setup (`src/adb.rs`, `src/fast.rs`, `src/iphone.rs`, `src/cameras.rs`, `src/tools.rs`, `src/audio.rs`).
- **Windows virtual camera and filters:** DirectShow and Media Foundation camera DLLs, shared-memory IPC, and elevated machine-wide camera registration (`camera/`).
- **Installers and updater:** Linux install script, Windows NSIS installer, release asset verification, and in-app updates (`site/install.sh`, `packaging/akuku.nsi`, `src/update.rs`).

### Out of Scope

- **Exposure of the QR code or pairing token:** treat the QR code like a password. Anyone on the same network who has the pairing code can connect as the camera.
- **Pre-existing root/Administrator access or physical access** to an unlocked device.
- **Known early-release limitations:** unsigned Windows binaries triggering SmartScreen warnings, and browser warnings for the self-signed certificate on the offline local HTTPS fallback.
- **Unsupported platforms and old releases:** Windows 10 (unsupported), macOS (currently untested), and releases older than the latest version.
- **Third-party software:** vulnerabilities solely in upstream components (`FFmpeg`, `scrcpy`, `adb`, `v4l2loopback`, browsers, or OS camera stacks) that are not caused by Akuku's integration—please report those upstream.
- **Automated scanner output** without a concrete, reproducible impact.
