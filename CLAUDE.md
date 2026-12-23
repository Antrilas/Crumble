# Crumble: Voice- und Text-Chat für Windows

Die App heißt Crumble, die Gruppe CMFC ("Cookie Monster Fan Club"). Intern bleibt überall `claudecord`: Projektordner, Dienst und Befehl auf dem VPS.

Private App für einen kleinen Freundeskreis: Textchat mit Bildern und Voice-Calls, aufgeteilt in Channels.
Stand: 23.12.2026. Etappe 1 ist gebaut, der Nutzer geht vorerst davon aus, dass Voice funktioniert. Noch offen: Gespräch mit den Freunden, echter 30-Minuten-Lauf, Hörvergleich mit Discord. Etappe 2 steht: Fenster (`crumble.exe`), Registrierung mit Freischaltung, Channels, Textchat mit Verlauf, Bearbeiten, Löschen und Ungelesen, dazu Voice-Beitritt, Stummschalten und Sprechanzeige. Server und Statusseite laufen auf dem VPS. Etappe 3 ist gebaut: Spracherkennung mit Vorlauf, Sprechtaste, Rauschfilter, Pegelanpassung, Geräteauswahl, Lautstärke pro Person, Mikrofonlautstärke, Empfindlichkeit mit Live-Pegel, Mikrofontest, Statistik-Seite mit Durchschnitt der letzten Minute. Noch offen: Hörtest mit echten Stimmen. Etappe 4 ist gebaut: formatierte Nachrichten, Bilder und Dateien, Smilies, Klipy-Suche.

## Rahmen

- Etwa 3 Nutzer, alle auf Windows. Nie 50. Nicht auf Wachstum optimieren.
- Alle nutzen Headsets, vermutlich mit Kabel (noch nicht sicher, Bluetooth ist möglich).
- Client-Server-System. Der Server läuft auf einem kleinen Linux-VPS.
- Vorgabe des Nutzers: sehr effizienter Code.
- Größte Sorge des Nutzers: schlechte Voice-Qualität. Sie hat Vorrang vor allen anderen Funktionen.
- So wenig wie möglich testen, dem Nutzer dauert es sonst zu lange: kompilieren und ein kurzer Blick auf das Geänderte genügen.
- Nicht nach jeder Änderung ausliefern: Änderungen lokal sammeln. Hochladen, Release und Server-Update erst, wenn der Nutzer es sagt, und nicht jedes Mal danach fragen.
- Mit dem Nutzer Deutsch sprechen. Alle Texte der App, der Servermeldungen und der Statusseite sind englisch, Kommentare und Verwaltungsbefehle deutsch.

## Funktionen

**Text**
- Mehrere Text-Channels mit gespeichertem Verlauf
- Nachrichten bearbeiten und löschen, Ungelesen-Markierung
- Freundesliste: alle freigeschalteten Leute mit Online-Anzeige, Klick öffnet einen Direktchat. Er ist ein Channel der Art `Direct`, den der Server nur den beiden zeigt. Bewusst ohne Freundschaftsanfragen
- Status, den jeder selbst unter seinem Namen einstellt: Online, Abwesend, Bitte nicht stören (Taskleiste blinkt nicht), Unsichtbar. Der Server merkt ihn sich je Person und verschweigt Unsichtbare den anderen, auch auf der Statusseite. Nur im Voice-Channel sind sie zu sehen
- Formatierung: fett, kursiv, durchgestrichen, Überschriften, Listen, Adressen anklickbar. Code vorerst nicht, vom Nutzer so gewollt. Gesendet und gespeichert wird immer Markdown (`markdown.rs`)
- Schreibfeld zeigt die Formatierung direkt (`editor.rs`: ein Rich Edit von Windows als eigenes Fenster über dem Slint-Feld), umschaltbar auf Markdown. Eingabe sendet, Umschalt+Eingabe neue Zeile
- 40 eigene Smilies: 32 angebissene Kekse ohne Punkte im Gesicht und 8 nur aus Augen (vom Nutzer so gewählt), dazu normale Emojis. In Nachrichten als `:happy:` oder Kürzel wie `:)`. Gezeichnet in `ui/smilies.py`, das erzeugt Schrift und Bilder; Neues dort und in `smilies.rs` nur hinten anfügen. Reaktionen unter Nachrichten sind als Nächstes angedacht
- Dateien aller Art bis 50 MB, bis zu 10 pro Nachricht: einfügen, ins Fenster ziehen oder auswählen (`media.rs`). PNG, JPEG, WebP und GIF als Vorschau im Chat und in der Vollansicht, GIFs bis 10 MB bewegen sich im Chat, aber nur sichtbar und im Vordergrund. Bewegte Bilder über 4 Megapixel sind gewöhnliche Dateien ohne Vorschau: Ausgepackt brauchen sie Hunderte MB
- GIFs, Sticker und Memes von Klipy (`klipy.rs`, `gifs.rs`, `ui/gifs.slint`), Suche wie in Discord. Vom Nutzer so entschieden: direkt aus der App, Klipy sieht dabei die IP. Klipy verbietet ohne Genehmigung den Weg über unseren Server, Speichern und Umsortieren, verlangt wird der Text „Search KLIPY“. Eine Nutzerkennung senden wir nicht. Die Nachricht ist nur `[KLIPY 498x280 Titel](Adresse)`, geladen wird ausschließlich von `*.klipy.com`
- Der Schlüssel für Klipy steht nie im Repository: beim Release im GitHub-Secret `KLIPY_KEY`, lokal in `crumble_klipy.txt` im Projektordner. Ohne ihn fehlt nur der GIF-Knopf. Zum Testen `CRUMBLE_KLIPY=http://127.0.0.1:…/` (nur Debug-Build)
- Angefangener Text und Anhänge bleiben in ihrem Channel. Bearbeiten und Löschen nur mit Verbindung, Unbestätigtes geht beim nächsten Verbinden noch einmal hinaus
- Neue Nachrichten im Hintergrund lassen die Taskleiste blinken
- Symbol neben der Uhr (`tray.rs`): grüne Kopfhörer heißt selbst im Call, grüner Punkt andere im Voice, roter Punkt Ungelesenes. Das X versteckt das Fenster nur, vom Nutzer so gewollt, beendet wird mit Rechtsklick und „Quit“. Ein zweiter Start mit denselben Daten holt das Fenster hervor (`single.rs`)

**Voice**
- Mehrere Voice-Channels, Beitritt per Klick
- Mikrofon und Ausgabe getrennt stummschalten (ohne Ausgabe schweigen auch die Töne), im Voice-Channel sehen alle beides als Symbol, Lautstärkeregler pro Person, Sprechanzeige
- Mikrofon und Ausgabe starten beim Beitreten im Hintergrund, solange steht dort „Connecting…“ (`open_audio` in `session.rs`). Langsames Headset nachstellen: `CRUMBLE_SLOW_AUDIO=5000` (nur Debug-Build)
- Töne beim Beitreten und Verlassen, bei einem selbst und bei anderen im selben Channel (`cue.rs`)
- Push-to-Talk oder automatische Spracherkennung
- Auswahl von Mikrofon und Ausgabegerät

**Scherz:** Premium-Seite mit drei Stufen, die alle dieselben 10 Funktionen haben (`premium.slint`). Ohne echte Zahlung, nie Zahlungsdaten abfragen. Alle Kauf-Knöpfe öffnen ein YouTube-Video. Zwei feste Keys (`premium` in `settings.rs`) blenden den Kauf-Knopf aus und ergänzen den Fenstertitel, vom Nutzer so gewollt.

**Ausdrücklich nicht gewünscht:** Video-Calls, Screen-Sharing

**Vorerst nicht geplant:** Threads, Suche, Rollen, Rechte, Kick/Bann, Code-Signatur

## Aussehen

Vom Nutzer gewählt (Entwurf "Blue monster"): kräftig blaue Leiste, dunkler Chat, runde Formen, Keks-Akzente, Kekse als Profilbilder. Jeder baut seinen auf der Profilseite selbst: 18 Teigfarben, 5 Formen, bis zu 3 von 24 Toppings in eigener Farbe, davon 9 im Stil von Paint gekritzelt (Vorlage des Nutzers), eines davon ist nur für eine Person wählbar (`may_pick` in `look.rs`, prüft auch der Server), (`cookie.rs`, Nummern in `look.rs`). Neues dort nur hinten anfügen. Eigene Motive, nie die Originalfigur. Farben in `theme.slint` und `status.html`.

## Technik (vorgeschlagen, vom Nutzer nicht im Einzelnen bestätigt)

| Teil | Wahl |
|---|---|
| Sprache | Rust für Client und Server, ein Cargo-Workspace |
| Transport | QUIC mit `quinn`, TLS 1.3 |
| Text und Bilder | Zuverlässige QUIC-Streams |
| Sprache | QUIC-Datagramme (unzuverlässig, keine erneute Übertragung) |
| Codec | Opus, 48 kHz, mono, 10-ms-Pakete, 64 bis 96 kbit/s, ab 48 kbit/s im Modus mit geringer Verzögerung |
| Audio-Ein-/Ausgabe | WASAPI |
| Oberfläche | Slint ab 1.16 (`StyledText` für Markdown) |
| Server-Daten | SQLite, Bilder als Dateien |

Versionen vor dem Einbau auf Aktualität prüfen. Vor der Weitergabe der App die Slint-Lizenz prüfen.

Vorgeschlagene Struktur:

```
crates/
  protocol/   Nachrichtentypen und Paketformat, von beiden Seiten genutzt
  audio/      Aufnahme, Wiedergabe, Opus, Puffer, Filter
  server/     Linux-Server
  client/     Windows-Client mit Slint
```

### Regeln für die Architektur

- Der Server mischt und dekodiert kein Audio. Er leitet Pakete nur an die anderen im Channel weiter.
- Jeder Client dekodiert die Sprecher einzeln und mischt selbst.
- Es gibt eine Verbindung pro Client. Sprache hat Vorrang, Dateien laufen in eigenen Streams dahinter und werden im Gespräch gebremst: 500 kB/s nach oben, 2 MB/s nach unten.
- Im Audio-Callback keine Speicherallokation, keine Locks, keine blockierenden Aufrufe.

## Voice-Qualität

| Problem | Maßnahme |
|---|---|
| Aussetzer durch Verlust oder Schwankungen | Adaptiver Jitter-Buffer, jedes Datagramm trägt auch die zwei vorigen Opus-Pakete (statt Opus-FEC, das den Codec verschlechtert), sonst Opus-Fehlerverdeckung (PLC) |
| Abgehackte Satzanfänge | Vorlauf puffern und beim Einsetzen der Sprache mitsenden |
| Unterschiedliche Lautstärken | Automatische Pegelanpassung und Regler pro Person |
| Rauschen, Tastatur | Rauschfilter in Stufen, abschaltbar |
| Zunehmendes Knacken | Taktabweichung der Soundkarten laufend ausgleichen |
| Dumpfe Stimme bei Bluetooth | Headset wechselt in den Telefonmodus. Anderes Mikrofon wählbar machen |
| Echo | Niedrige Priorität, weil alle Headsets nutzen. Echofilter später als Option |

Rauschfilter, Pegelanpassung und Spracherkennung kommen aus `sonora` 0.3 (WebRTC-Audiokette in Rust). Gemessen: keine Allokationen, rund 0,4 % eines Kerns, 12 oder 21 dB weniger Rauschen, knapp 10 ms Verzögerung (ausgeschaltet 0). Der Echofilter wäre dort auch vorhanden.
Vorschlag nach dem Vergleich mit TeamSpeak, noch nicht gebaut: neuronale Verlustverdeckung von libopus einschalten (Feature `dred`, Decoder-Komplexität 5), danach RNNoise gegen Tippgeräusche testen.
Plan B, bisher nicht nötig: die originale WebRTC-Audiobibliothek in C++ einbinden.

So laufen Sprechpausen: Die Paketnummer zählt alle 10 ms weiter, gesendet wird nur alle 100 ms ein leeres Lebenszeichen. Damit bleiben Takt, Laufzeit und Messwerte beim Empfänger gültig. Beim Einsetzen der Sprache gehen bis zu 130 ms Vorlauf auf einmal hinaus (`held` im Datagramm), der Empfänger holt die Zeit durch Kürzen auf. Encoder und Decoder fangen nach jeder Pause neu an.

**Zielwerte (noch zu messen):** unter 150 ms von Mund zu Ohr, unter 2 % CPU im Gespräch, unter 100 MB RAM im Client.

## Zugang und Sicherheit

- Registrieren in der App nur mit Benutzername und Passwort, keine E-Mail, keine Einladungen. Neue Konten sind gesperrt, bis sie auf der Statusseite freigeschaltet werden. Freischalten darf jeder mit freigeschaltetem Konto. Das erste Konto auf einem leeren Server ist sofort frei.
- Nach der Anmeldung genügt der Geräteschlüssel, das Passwort wird auf dem PC nicht gespeichert. Auf dem Server liegt nur ein Argon2id-Hash.
- Verwaltung am Server: `liste`, `freischalten <Name>`, `sperren <Name>`, `entfernen <Name>`, `passwort <Name>` (neues zufälliges Passwort, wenn jemand seines vergessen hat). Die Statusseite kann neue Konten freischalten und alle Nutzer löschen. Wer online ist, wird dabei getrennt, die Nachrichten bleiben. Sie und die Direktchats gehören danach jedem neuen Konto mit dem Namen, die Statusseite warnt davor.
- Je Adresse höchstens 50 falsche Passwörter in 10 Minuten (ungültige Namen, neue Konten und das Warten auf die Freischaltung zählen nicht) und 6 Verbindungen ohne Anmeldung. Hinter einem Reverse-Proxy muss dessen Adresse als `CLAUDECORD_PROXY=<IP>` in `/etc/claudecord.env` stehen, sonst zählen alle Besucher der Statusseite als einer.
- Geräte aus der Zeit der Einladungen bleiben ohne Konto zugelassen. Registriert sich so jemand unter seinem Namen am selben Gerät, ist das Konto sofort frei.
- Den Server gibt man beim Anmelden an, ohne Port (Standard 47800). In der EXE steht keine Adresse. Den Schlüssel des Servers merkt sich die App beim ersten Verbinden (`crumble_server.txt`, nach dem Abmelden `crumble_last_server.txt`) und verweigert danach jeden anderen.
- Alles, was die App speichert, liegt neben der EXE in Dateien, die mit `crumble_` anfangen (`files.rs`). Bis 0.2.0 lag es in `%APPDATA%\claudecord`, der erste Start holt es dort ab. Testläufe darum immer mit `--daten`, sonst ziehen die echten Daten des Nutzers um.
- IP-Adressen der Clients tauchen nirgends auf: nicht in Protokollen, nicht in der App, nicht auf der Statusseite (Vorgabe des Nutzers).
- Protokoll der App: `crumble_log.txt` (`log.rs`), nie mit Nachrichten, Namen, Schlüsseln oder Adressen. Bleibt auf dem PC, „Show log“ in den Einstellungen zeigt es. Nie aus der Audio-Verarbeitung schreiben.
- Passwort ändern auf der Profilseite. Danach sind alle anderen Geräte und Browser der Person abgemeldet.
- Transport verschlüsselt, keine Ende-zu-Ende-Verschlüsselung.
- Der Server prüft Dateigröße und Bilder, entfernt Angaben zu Kamera und Ort ohne neues Komprimieren (`picture.rs`) und legt Dateien unter `dateien` ab, zusammen höchstens 30 GB. Uploads lehnt er ab, sobald danach weniger als 100 MB auf dem Laufwerk frei wären (`disk.rs`). Die Statusseite zeigt den Platz und warnt unter 500 MB. Mit der Nachricht verschwinden sie. Die App öffnet Dateien nie selbst und markiert Gespeichertes als aus dem Internet.
- Tägliche Sicherung von Datenbank und Bildern.

## Server

- Adressen und Zugang stehen in `CLAUDE.local.md`. Die Datei ist von Git ausgeschlossen: Das Projekt soll öffentlich auf GitHub, darum nie Adressen, Namen oder Zugänge in andere Dateien schreiben.
- Ubuntu, Dienst `claudecord` (UDP 47800), Daten in `/var/lib/claudecord`. Statusseite auf TCP 8080 für alle freigeschalteten Konten, eine Admin-Rolle gibt es nicht (vom Nutzer so entschieden).
- Aktualisieren mit `deploy/ausliefern.ps1`: bauen, hochladen, `install.sh`. Das sichert vorher Datenbank, Konten und Programm nach `/var/backups/claudecord` (die letzten 5, ohne hochgeladene Dateien). Antwortet die neue Version nicht, läuft von selbst wieder die alte.
- Rust-Version für alle festgelegt in `rust-toolchain.toml`. Beim Release laufen Client-, Server-Tests und der Bau gleichzeitig. `lto = "fat"` bleibt, vom Nutzer so gewollt.
- Neuerungen stehen englisch und für Nutzer verständlich in `CHANGELOG.md`, das Neueste oben, und werden mit jeder spürbaren Änderung ergänzt. Die App zeigt sie unter „What's new“ (`notes.rs`), beim Release liegen sie als `notes.md` daneben. Ohne Abschnitt für die neue Version schlägt das Release fehl.
- Der UDP-Port muss in der Server-Firewall und in der des Anbieters offen sein.

## Etappen

1. **Voice-Test:** Server und einfacher Client ohne richtige Oberfläche, zuerst lokal, dann über den VPS.
2. **Grundgerüst:** Oberfläche, Anmeldung, Channels, Textchat mit Verlauf.
3. **Voice komplett:** Push-to-Talk, Spracherkennung, Geräteauswahl, Lautstärkeregler, Filter.
4. **Bilder und Formatierung**
5. **Weitergabe:** eine einzelne EXE für die Freunde, Sicherung auf dem Server. Vom Nutzer gewünscht: öffentliches GitHub-Repository, die EXE entsteht dort bei jedem Release, die App aktualisiert sich von dort selbst. Vor dem ersten Hochladen zeigen, was öffentlich wird.

### Etappe 1 ist fertig, wenn

- drei Clients gleichzeitig miteinander sprechen können,
- das Gespräch bei simulierten 5 % Paketverlust und 30 ms Schwankung verständlich bleibt,
- 30 Minuten ohne zunehmendes Knacken oder wachsende Verzögerung laufen,
- Verzögerung, Paketverlust und Pufferstand angezeigt werden,
- die Nutzer im direkten Vergleich mit Discord keinen klaren Nachteil hören.

## Testen

- `client.exe` ist das Konsolenprogramm zum Messen. `--daten <Ordner>` und `--stumm` erlauben mehrere Clients auf einem Rechner, auch bei `crumble.exe`.
- `--server <Host:Port>` füllt bei der Anmeldung die Adresse eines lokalen Servers vor.
- Fenster fernsteuern: mit `SLINT_EMIT_DEBUG_INFO=1` und `--features slint/mcp --target-dir target/mcp` bauen, mit `SLINT_MCP_PORT` starten, `SLINT_BACKEND=headless-software` läuft unsichtbar.
- Das formatierte Schreibfeld gibt es nur in einem echten Fenster, mit `headless-software` bleibt das Markdown-Feld. Nie die Zwischenablage des Nutzers zum Testen überschreiben.
- Tippen in Felder von Slint immer mit echten Tastenmeldungen an das Testfenster prüfen, nie nur über den MCP-Server: Der umgeht die Tastatur von Windows, und das Schreibfeld kann sie festhalten (`yielded` in `editor.rs`). `CRUMBLE_FRONT` lässt ein Testfenster glauben, es sei vorn (nur Debug-Build).
- Nie Tasten wie Esc systemweit simulieren, sie landen im Fenster des Nutzers. Für die Sprechtaste F13 nehmen, sonst Tasten nur an das Testfenster schicken.
- Bei jeder Änderung am Protokoll `ALPN` erhöhen, Client und Server gemeinsam aktualisieren: zuerst das Release, und sobald es online ist, sofort den Server. Dazwischen kommen nur schon aktualisierte Apps nicht hinein. Die App sucht beim Start und dann alle 5 Minuten selbst nach Updates und lädt sie mit höchstens 2 MB/s.

## Risiken

- Textauswahl und lange Verläufe funktionieren in Slint 1.19. Lange Verläufe mit vielen Bildern noch ausprobieren. Zeilen einer `ListView` brauchen eine Höhe, die nicht von `if`-Teilen abhängt, sonst stimmt das Scrollen nicht.
- `StyledText::from_markdown` meldet Fehler bei nicht unterstützter Syntax. Dann als reinen Text anzeigen.

## Offene Fragen

- Headsets wirklich alle mit Kabel?
