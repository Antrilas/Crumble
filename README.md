# Crumble

Voice and text chat for a small group of friends. Windows client, Linux server, written in Rust.

- Voice over QUIC datagrams with Opus at 48 kHz, an adaptive jitter buffer and redundancy against packet loss
- Noise suppression, voice activation or push to talk, volume per person
- Text channels with history, private chats with your friends
- Formatted messages: type them the way they will look, or switch to Markdown
- Our own cookie smilies, and all the usual emojis
- Search for GIFs, stickers and memes, powered by KLIPY. The app loads them straight from there, so KLIPY sees your IP address
- Send any file up to 50 MB by pasting, dropping or picking it. Pictures and GIFs show up in the chat, without the camera and location data they came with
- Build your own cookie as a profile picture

## Install

Download `crumble.exe` from the [latest release](https://github.com/Antrilas/Crumble/releases/latest) and start it. There is no installer. Put it in a folder of its own: your settings and your sign-in are stored next to it in files starting with `crumble_`. Never share those files, they contain the key of your device. Windows may warn about an unknown publisher because the file is not signed. Later versions install themselves.

You need the address of a server and an account that someone there has activated.

## Server

`deploy/bauen.ps1` builds the server for Linux, `deploy/install.sh` installs it as a systemd service. It uses UDP port 47800 for the app and TCP port 8080 for the status page. The first account on a new server is activated automatically, so register yours right after the installation. Everyone after that is activated on the status page. If the status page runs behind a reverse proxy, put `CLAUDECORD_PROXY=<its IP address>` into `/etc/claudecord.env`. `claudecord passwort <name>` assigns a new password to someone who forgot theirs.

---

[![Made with Slint](https://raw.githubusercontent.com/slint-ui/slint/master/logo/MadeWithSlint-logo-light.svg)](https://slint.dev)

Crumble is a private fan project and not affiliated with Sesame Workshop or KLIPY.
