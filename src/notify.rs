use std::f32::consts::PI;
use std::thread;

use rodio::buffer::SamplesBuffer;
use rodio::{OutputStream, Sink};

const MAX_BODY_CHARS: usize = 180;
const CHIME_SAMPLE_RATE: u32 = 48_000;

fn truncate_text(text: &str, max_chars: usize) -> String {
    let trimmed = text.trim();
    let mut chars = trimmed.chars();
    let mut out = String::new();
    for _ in 0..max_chars {
        match chars.next() {
            Some(c) => out.push(c),
            None => return out,
        }
    }
    if chars.next().is_some() {
        out.push('…');
    }
    out
}

/// Builds a soft, pleasant two-tone WhatsApp-inspired harmonic chime (~180ms total).
pub(crate) fn build_chime_samples(sample_rate: u32) -> Vec<f32> {
    let sr = sample_rate.max(8_000) as f32;
    let total_secs = 0.180f32;
    let total_samples = (sr * total_secs).round() as usize;
    let mut out = Vec::with_capacity(total_samples);

    // Note 1: E5 (659.25 Hz) from 0ms to 95ms
    let n1_end = 0.095f32;
    // Note 2: A5 (880.0 Hz) from 75ms to 180ms
    let n2_start = 0.075f32;
    let n2_end = total_secs;
    let attack = 0.006f32;

    for i in 0..total_samples {
        let t = i as f32 / sr;
        let mut s = 0.0f32;

        if t <= n1_end {
            let env = if t < attack {
                t / attack
            } else {
                (-(t - attack) * 32.0).exp()
            };
            let phase = 2.0 * PI * 659.25 * t;
            s += env * (phase.sin() + 0.12 * (2.0 * phase).sin());
        }

        if t >= n2_start && t <= n2_end {
            let lt = t - n2_start;
            let env = if lt < attack {
                lt / attack
            } else {
                (-(lt - attack) * 24.0).exp()
            };
            let phase = 2.0 * PI * 880.0 * lt;
            s += env * (phase.sin() + 0.10 * (2.0 * phase).sin());
        }

        out.push((s * 0.16).clamp(-0.5, 0.5));
    }

    out
}

#[allow(dead_code)]
pub fn notify_incoming_message(title: &str, body: &str) {
    let title = {
        let t = title.trim();
        if t.is_empty() {
            "WhatsApp".to_string()
        } else {
            truncate_text(t, 80)
        }
    };
    let body = truncate_text(body, MAX_BODY_CHARS);

    let _ = thread::Builder::new()
        .name("wa-notify-toast".to_string())
        .spawn(move || {
            #[cfg(windows)]
            {
                use winrt_notification::{Duration as ToastDuration, Toast};
                if let Err(err) = Toast::new(Toast::POWERSHELL_APP_ID)
                    .title(&title)
                    .text1(&body)
                    .sound(None)
                    .duration(ToastDuration::Short)
                    .show()
                {
                    tracing::warn!("Falha ao exibir notificação do Windows: {err}");
                }
            }
            #[cfg(not(windows))]
            {
                let _ = (title, body);
            }
        });
}

#[allow(dead_code)]
pub fn play_notification_chime() {
    let _ = thread::Builder::new()
        .name("wa-notify-chime".to_string())
        .spawn(|| {
            let Ok((_stream, handle)) = OutputStream::try_default() else {
                return;
            };
            let Ok(sink) = Sink::try_new(&handle) else {
                return;
            };
            let samples = build_chime_samples(CHIME_SAMPLE_RATE);
            sink.append(SamplesBuffer::new(1, CHIME_SAMPLE_RATE, samples));
            sink.sleep_until_end();
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn build_chime_samples_shape_and_bounds() {
        let samples = build_chime_samples(48_000);
        assert!(!samples.is_empty());
        assert_eq!(samples.len(), 8_640);
        let peak = samples
            .iter()
            .fold(0.0f32, |acc, &s| acc.max(s.abs()));
        assert!(peak > 0.05, "expected audible chime peak, got {peak}");
        assert!(peak <= 0.5, "expected soft chime amplitude <= 0.5, got {peak}");
    }

    #[test]
    fn truncate_text_respects_char_boundaries() {
        assert_eq!(truncate_text("olá mundo", 20), "olá mundo");
        assert_eq!(truncate_text("áéíóú", 3), "áéí…");
        assert_eq!(truncate_text("  oi  ", 10), "oi");
    }
}
