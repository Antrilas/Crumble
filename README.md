# Crumble

Voice and text chat for a small group of friends. Windows client, Linux server, written in Rust.

- Voice over QUIC datagrams with Opus at 48 kHz, an adaptive jitter buffer and redundancy against packet loss
- Noise suppression, voice activation or push to talk, volume per person
- Text channels with history
- Build your own cookie as a profile picture

## Install

Download `crumble.exe` from the [latest release](https://github.com/Antrilas/Crumble/releases/latest) and start it. There is no installer. Windows may warn about an unknown publisher because the file is not signed. Later versions install themselves.

You need the address of a server and an account that someone there has activated.

## Server

`deploy/bauen.ps1` builds the server for Linux, `deploy/install.sh` installs it as a systemd service. It uses UDP port 47800 for the app and TCP port 8080 for the status page.

---

[![Made with Slint](https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-light.svg)](https://slint.dev)

Crumble is a private fan project and not affiliated with Sesame Workshop.
