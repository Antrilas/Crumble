//! Opus für Sprache: 48 kHz, mono, 10-ms-Pakete.

use opusic_c::{Application, Bitrate, Channels, Decoder, Encoder, ErrorCode, SampleRate, Signal};

use crate::FRAME;

/// Obergrenze, genügt für 256 kbit/s mit Schwankungen.
pub const MAX_PACKET: usize = 500;

/// Ab hier arbeitet Opus bei Sprache ohnehin nur mit CELT. Der Modus mit geringer
/// Verzögerung beschränkt sich darauf und braucht 4 ms weniger Vorschau.
const LOW_DELAY_FROM: u32 = 48_000;

#[derive(Debug)]
pub struct Error(ErrorCode);

impl std::fmt::Display for Error {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Opus: {:?}", self.0)
    }
}

impl std::error::Error for Error {}

impl From<ErrorCode> for Error {
    fn from(code: ErrorCode) -> Self {
        Self(code)
    }
}

pub struct VoiceEncoder(Encoder);

impl VoiceEncoder {
    pub fn new(bitrate: u32) -> Result<Self, Error> {
        let application = match bitrate {
            LOW_DELAY_FROM.. => Application::LowDelay,
            _ => Application::Voip,
        };
        let mut enc = Encoder::new(Channels::Mono, SampleRate::Hz48000, application)?;
        enc.set_bitrate(Bitrate::Value(bitrate))?;
        enc.set_signal(Signal::Voice)?;
        enc.set_complexity(10)?;
        Ok(Self(enc))
    }

    /// Kodiert 10 ms und liefert die Paketlänge.
    pub fn encode(
        &mut self,
        pcm: &[f32; FRAME],
        out: &mut [u8; MAX_PACKET],
    ) -> Result<usize, Error> {
        Ok(self.0.encode_float_to_slice(pcm, out)?)
    }

    /// Vergisst alles bisher Kodierte. Der Empfänger muss dasselbe tun.
    pub fn reset(&mut self) -> Result<(), Error> {
        Ok(self.0.reset()?)
    }

    /// Verzögerung des Codecs in Samples.
    pub fn look_ahead(&mut self) -> Result<u32, Error> {
        Ok(self.0.get_look_ahead()?)
    }
}

pub struct VoiceDecoder(Decoder);

impl VoiceDecoder {
    pub fn new() -> Result<Self, Error> {
        Ok(Self(Decoder::new(Channels::Mono, SampleRate::Hz48000)?))
    }

    /// Dekodiert ein Paket. Pakete, die nicht genau 10 ms enthalten, sind ungültig.
    pub fn decode(&mut self, packet: &[u8], out: &mut [f32; FRAME]) -> Result<(), Error> {
        // Ein leeres Paket würde libopus als Verlust behandeln.
        if packet.is_empty() {
            return Err(ErrorCode::InvalidPacket.into());
        }
        match self.0.decode_float_to_slice(packet, out, false)? {
            FRAME => Ok(()),
            _ => Err(ErrorCode::InvalidPacket.into()),
        }
    }

    /// Vergisst alles bisher Dekodierte. Ohne Allokation.
    pub fn reset(&mut self) -> Result<(), Error> {
        Ok(self.0.reset()?)
    }

    /// Überbrückt ein verlorenes Paket (PLC).
    pub fn conceal(&mut self, out: &mut [f32; FRAME]) -> Result<(), Error> {
        self.0.decode_float_to_slice(&[], out, false)?;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::f32::consts::TAU;

    fn tone(start: usize) -> [f32; FRAME] {
        std::array::from_fn(|i| ((start + i) as f32 * 440.0 * TAU / 48_000.0).sin() * 0.3)
    }

    fn rms(x: &[f32]) -> f32 {
        (x.iter().map(|s| s * s).sum::<f32>() / x.len() as f32).sqrt()
    }

    #[test]
    fn roundtrip_keeps_signal_and_reported_delay() {
        let mut enc = VoiceEncoder::new(64_000).unwrap();
        let mut dec = VoiceDecoder::new().unwrap();
        let (mut input, mut output, mut bytes) = (Vec::new(), Vec::new(), 0);
        let mut packet = [0; MAX_PACKET];
        for n in 0..100 {
            // Ansteigender Ton: nicht periodisch, die Verzögerung ist damit eindeutig.
            let pcm = std::array::from_fn(|i| {
                let t = (n * FRAME + i) as f64 / 48_000.0;
                ((200.0 * t + 700.0 * t * t) * std::f64::consts::TAU).sin() as f32 * 0.3
            });
            let len = enc.encode(&pcm, &mut packet).unwrap();
            let mut out = [0.0; FRAME];
            dec.decode(&packet[..len], &mut out).unwrap();
            input.extend(pcm);
            output.extend(out);
            bytes += len;
        }
        // Korrelation statt Differenz: Der Sprachmodus filtert Tiefen und dreht die Phase.
        let a = &input[FRAME * 20..FRAME * 70];
        let correlation = |delay: usize| {
            let b = &output[FRAME * 20 + delay..FRAME * 70 + delay];
            let dot: f32 = a.iter().zip(b).map(|(a, b)| a * b).sum();
            dot / a.len() as f32 / (rms(a) * rms(b))
        };
        let best = (0..FRAME)
            .max_by(|&a, &b| correlation(a).total_cmp(&correlation(b)))
            .unwrap();
        assert!(correlation(best) > 0.98, "{}", correlation(best));
        let reported = enc.look_ahead().unwrap() as usize;
        assert!(best.abs_diff(reported) < 48, "{best} statt {reported}");
        let kbps = bytes as f32 * 8.0 / 1000.0;
        assert!((20.0..80.0).contains(&kbps), "{kbps} kbit/s");
    }

    #[test]
    fn concealment_continues_the_signal() {
        let mut enc = VoiceEncoder::new(64_000).unwrap();
        let mut dec = VoiceDecoder::new().unwrap();
        let mut packet = [0; MAX_PACKET];
        let mut out = [0.0; FRAME];
        for n in 0..20 {
            let len = enc.encode(&tone(n * FRAME), &mut packet).unwrap();
            dec.decode(&packet[..len], &mut out).unwrap();
        }
        dec.conceal(&mut out).unwrap();
        assert!(rms(&out) > 0.05, "Verlust klingt wie Stille: {}", rms(&out));
    }

    #[test]
    fn rejects_bad_packets() {
        let mut dec = VoiceDecoder::new().unwrap();
        let mut out = [0.0; FRAME];
        assert!(dec.decode(&[], &mut out).is_err());
        assert!(dec.decode(&[0xff; 3], &mut out).is_err());
    }
}
