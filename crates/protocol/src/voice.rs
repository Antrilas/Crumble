//! Format eines Sprach-Datagramms.
//!
//! Jedes trägt neben dem aktuellen auch die zwei vorigen Opus-Pakete. Gehen bis zu zwei am
//! Stück verloren, liefert das nächste den Inhalt ohne Qualitätsverlust nach. Bei drei
//! Leuten ist die dreifache Datenmenge (rund 250 kbit/s pro Sprecher) unerheblich.
//!
//! In Sprechpausen kommen nur ab und zu Datagramme ohne aktuelles Paket. Sie zeigen, dass
//! Stille beabsichtigt ist, und halten die Messwerte des Empfängers aktuell.

use crate::PeerId;

/// Sprecher (2), Nummer (4), Zähler (4), Alter (2), zurückgehalten (1), Längen der vorigen
/// Pakete (2 × 2), alles Little Endian. Danach folgen die Pakete, das älteste zuerst.
pub const HEADER: usize = 17;

#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Voice<'a> {
    /// Vom Server gesetzt, der Wert des Clients wird überschrieben.
    pub speaker: PeerId,
    /// Nummer des aktuellen Pakets. Läuft auch in Sprechpausen alle 10 ms weiter.
    pub seq: u32,
    /// Zählt die gesendeten Datagramme, damit Verluste auffallen.
    pub count: u32,
    /// Zeit von der Aufnahme des ersten Samples bis zur Ankunft am Server, vom Sender
    /// geschätzt, in 0,1 ms. Dient nur der Anzeige der Verzögerung.
    pub age: u16,
    /// Um so viele Pakete später gesendet als normal. Betrifft den Vorlauf am Satzanfang.
    pub held: u8,
    /// Pakete `seq - 1` und `seq - 2`, leer, wenn sie fehlen.
    pub previous: [&'a [u8]; 2],
    /// Leer in einer Sprechpause.
    pub current: &'a [u8],
}

impl<'a> Voice<'a> {
    /// Länge als Datagramm.
    pub fn size(&self) -> usize {
        HEADER + self.previous[0].len() + self.previous[1].len() + self.current.len()
    }

    pub fn to_vec(&self) -> Vec<u8> {
        let mut out = Vec::with_capacity(self.size());
        out.extend(self.speaker.to_le_bytes());
        out.extend(self.seq.to_le_bytes());
        out.extend(self.count.to_le_bytes());
        out.extend(self.age.to_le_bytes());
        out.push(self.held);
        out.extend((self.previous[0].len() as u16).to_le_bytes());
        out.extend((self.previous[1].len() as u16).to_le_bytes());
        out.extend(self.previous[1]);
        out.extend(self.previous[0]);
        out.extend(self.current);
        out
    }

    /// Zerlegt ein Datagramm. `None`, wenn es ungültig ist.
    pub fn parse(datagram: &'a [u8]) -> Option<Self> {
        let (h, payload) = datagram.split_first_chunk::<HEADER>()?;
        let len = |i| u16::from_le_bytes([h[i], h[i + 1]]) as usize;
        let (second, payload) = payload.split_at_checked(len(15))?;
        let (first, current) = payload.split_at_checked(len(13))?;
        Some(Self {
            speaker: u16::from_le_bytes([h[0], h[1]]),
            seq: u32::from_le_bytes([h[2], h[3], h[4], h[5]]),
            count: u32::from_le_bytes([h[6], h[7], h[8], h[9]]),
            age: u16::from_le_bytes([h[10], h[11]]),
            held: h[12],
            previous: [first, second],
            current,
        })
    }
}

/// Trägt den Sprecher ein, ohne den Rest anzufassen.
pub fn set_speaker(datagram: &mut [u8], speaker: PeerId) {
    datagram[0..2].copy_from_slice(&speaker.to_le_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn roundtrip() {
        let voice = Voice {
            speaker: 1,
            seq: 0xdead_beef,
            count: 0xcafe_f00d,
            age: 512,
            held: 13,
            previous: [&[1, 2], &[3]],
            current: &[7, 8],
        };
        let mut data = voice.to_vec();
        set_speaker(&mut data, 700);
        assert_eq!(
            Voice::parse(&data),
            Some(Voice {
                speaker: 700,
                ..voice
            })
        );
    }

    #[test]
    fn rejects_invalid_datagrams() {
        let voice = Voice {
            speaker: 1,
            seq: 2,
            count: 2,
            age: 3,
            held: 0,
            previous: [&[1, 2], &[3]],
            current: &[4],
        };
        let data = voice.to_vec();
        // Zu kurz oder Länge größer als der Inhalt.
        for len in [0, HEADER - 1, HEADER, HEADER + 2] {
            assert_eq!(Voice::parse(&data[..len]), None, "{len}");
        }
    }

    #[test]
    fn pause_has_no_current_packet() {
        let voice = Voice {
            speaker: 1,
            seq: 2,
            count: 3,
            age: 4,
            held: 0,
            previous: [&[]; 2],
            current: &[],
        };
        assert_eq!(voice.to_vec().len(), HEADER);
        assert_eq!(Voice::parse(&voice.to_vec()), Some(voice));
    }
}
