// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::HashMap;

use base64::Engine;
use livi_core_proto::state::{DeviceStatus, Protocol, State};
use livi_ui_model::media::{Radio, Station, dab, fm};
use slint::{Rgba8Pixel, SharedPixelBuffer};

pub type Pixels = SharedPixelBuffer<Rgba8Pixel>;

pub struct MediaView {
    pub title: String,
    pub artist: String,
    pub album: String,
    pub app: String,
    pub duration_ms: f64,
    pub elapsed_ms: Option<f64>,
    pub playing: bool,
    pub can_seek: bool,
    pub artwork: Option<Option<Pixels>>,
    pub backdrop: Option<Pixels>,
    artwork_raw: Option<Option<String>>,
    pub session: String,
}

impl MediaView {
    pub fn decode(&mut self) {
        if let Some(raw) = self.artwork_raw.take() {
            // The existing decode worker owns this resize. Retain just a handful of
            // colour samples to stretch behind the player, never a per-frame blur.
            let artwork = raw.as_deref().and_then(decode);
            self.backdrop = artwork.as_ref().and_then(backdrop);
            self.artwork = Some(artwork);
        }
    }
}

#[derive(Clone)]
pub struct RadioView {
    pub radio: Radio,
    pub logos: Vec<Option<Pixels>>,
    pub tuned_logo: Option<Pixels>,
}

#[derive(Clone)]
pub struct Radios {
    pub dab: RadioView,
    pub fm: RadioView,
}

#[derive(Default)]
pub struct MediaReader {
    artwork: Option<String>,
    logos: HashMap<String, Option<Pixels>>,
    last_radio: Option<(Radio, Radio)>,
    shown_logos: [ShownLogos; 2],
}

#[derive(Default)]
struct ShownLogos {
    keys: Vec<Option<String>>,
    pixels: Vec<Option<Pixels>>,
}

fn backdrop(art: &Pixels) -> Option<Pixels> {
    let image = image::ImageBuffer::<image::Rgba<u8>, _>::from_raw(
        art.width(),
        art.height(),
        art.as_bytes(),
    )?;
    let tiny = image::imageops::resize(&image, 6, 6, image::imageops::FilterType::Triangle);
    Some(SharedPixelBuffer::clone_from_slice(tiny.as_raw(), 6, 6))
}

fn metadata(value: Option<String>) -> String {
    value.filter(|s| !s.trim().is_empty()).unwrap_or_default()
}

impl MediaReader {
    pub fn read(&mut self, state: &State) -> MediaView {
        let now = state.now_playing.clone();
        let sessions = state.sessions;
        let artwork_raw = (now.artwork != self.artwork).then(|| {
            self.artwork = now.artwork.clone();
            now.artwork.clone()
        });
        let duration_ms = now
            .duration_ms
            .filter(|ms| ms.is_finite() && *ms > 0.0)
            .unwrap_or_default();
        let source = now.app.filter(|s| !s.trim().is_empty()).or_else(|| {
            let active = sessions.active?;
            let device = state
                .devices
                .iter()
                .find(|d| d.status == DeviceStatus::Active && d.protocol == Some(active))?;
            device.name.clone().or_else(|| device.model.clone())
        });
        MediaView {
            title: metadata(now.title),
            artist: metadata(now.artist),
            album: metadata(now.album),
            app: metadata(source),
            duration_ms,
            elapsed_ms: now.elapsed_ms,
            playing: now.playing.unwrap_or(false),
            can_seek: duration_ms > 0.0
                && matches!(sessions.active, Some(Protocol::Carplay | Protocol::Airplay)),
            backdrop: None,
            artwork: None,
            artwork_raw,
            session: format!("{:?}:{}", sessions.active, sessions.position),
        }
    }

    pub fn read_radio(&mut self, state: &State) -> Option<Radios> {
        let next = (dab(state), fm(state));
        if self.last_radio.as_ref() == Some(&next) {
            return None;
        }
        self.last_radio = Some(next.clone());
        let view = |radio| RadioView {
            radio,
            logos: Vec::new(),
            tuned_logo: None,
        };
        Some(Radios {
            dab: view(next.0),
            fm: view(next.1),
        })
    }

    pub fn decode_radios(&mut self, r: &mut Radios) {
        for (band, view) in [&mut r.dab, &mut r.fm].into_iter().enumerate() {
            view.logos = self.station_logos(band, &view.radio.stations);
            view.tuned_logo = self.logo(&view.radio.tuned_logo);
        }
    }

    fn station_logos(&mut self, band: usize, stations: &[Station]) -> Vec<Option<Pixels>> {
        let shown = &self.shown_logos[band];
        if shown.keys.len() == stations.len()
            && shown.keys.iter().zip(stations).all(|(k, s)| *k == s.logo)
        {
            return shown.pixels.clone();
        }
        let pixels: Vec<_> = stations.iter().map(|s| self.logo(&s.logo)).collect();
        self.shown_logos[band] = ShownLogos {
            keys: stations.iter().map(|s| s.logo.clone()).collect(),
            pixels: pixels.clone(),
        };
        pixels
    }

    fn logo(&mut self, b64: &Option<String>) -> Option<Pixels> {
        let s = b64.as_ref()?;
        if let Some(px) = self.logos.get(s) {
            return px.clone();
        }
        let px = decode(s);
        self.logos.insert(s.clone(), px.clone());
        px
    }
}

pub fn decode(base64: &str) -> Option<Pixels> {
    let bytes = base64::engine::general_purpose::STANDARD
        .decode(base64)
        .ok()?;
    let img = image::load_from_memory(&bytes).ok()?.into_rgba8();
    Some(SharedPixelBuffer::clone_from_slice(
        img.as_raw(),
        img.width(),
        img.height(),
    ))
}

#[cfg(test)]
mod tests {
    use livi_core_proto::state::DabStation;

    use super::*;

    fn png() -> String {
        let mut bytes = Vec::new();
        image::RgbaImage::new(1, 1)
            .write_to(
                &mut std::io::Cursor::new(&mut bytes),
                image::ImageFormat::Png,
            )
            .unwrap();
        base64::engine::general_purpose::STANDARD.encode(bytes)
    }

    fn state(quality: u32, logo: &str) -> State {
        let mut state = State::default();
        state.dab.receiver = Some("stick".into());
        state.dab.station = Some(1);
        state.dab.signal.locked = true;
        state.dab.signal.quality = quality;
        state.dab.stations = vec![DabStation {
            service_id: 1,
            label: "One".into(),
            short_label: String::new(),
            ensemble: String::new(),
            channel: String::new(),
            frequency_hz: 0,
            favorite: false,
            hidden: false,
            logo: Some(logo.into()),
        }];
        state
    }

    #[test]
    fn idle_and_live_audio_do_not_offer_a_seek_target() {
        let mut reader = MediaReader::default();
        let mut s = State::default();
        let idle = reader.read(&s);
        assert!(idle.title.is_empty() && idle.artist.is_empty() && idle.app.is_empty());
        s.sessions.active = Some(Protocol::Carplay);
        s.now_playing.playing = Some(true);
        for duration in [None, Some(0.0), Some(-1.0), Some(f64::NAN)] {
            s.now_playing.duration_ms = duration;
            assert!(!reader.read(&s).can_seek);
        }
        s.now_playing.duration_ms = Some(12_000.0);
        assert!(reader.read(&s).can_seek);
        s.sessions.active = Some(Protocol::Androidauto);
        assert!(!reader.read(&s).can_seek);
    }

    #[test]
    fn backdrop_only_changes_when_the_cover_changes() {
        let mut reader = MediaReader::default();
        let mut s = State::default();
        s.now_playing.artwork = Some(png());
        let mut first = reader.read(&s);
        first.decode();
        let tiny = first.backdrop.unwrap();
        assert_eq!((tiny.width(), tiny.height()), (6, 6));

        s.now_playing.elapsed_ms = Some(2000.0);
        let mut tick = reader.read(&s);
        tick.decode();
        assert!(tick.artwork.is_none() && tick.backdrop.is_none());
        s.now_playing.artwork = None;
        let mut cleared = reader.read(&s);
        cleared.decode();
        assert!(matches!(cleared.artwork, Some(None)));
        assert!(cleared.backdrop.is_none());
    }

    #[test]
    fn logos_decode_after_the_read_and_stay_for_a_signal_change() {
        let logo = png();
        let mut reader = MediaReader::default();
        let mut first = reader.read_radio(&state(80, &logo)).unwrap();
        assert!(first.dab.logos.is_empty());
        reader.decode_radios(&mut first);
        let shown = first.dab.logos[0].clone().unwrap();
        let mut again = reader.read_radio(&state(20, &logo)).unwrap();
        reader.decode_radios(&mut again);
        let kept = again.dab.logos[0].clone().unwrap();
        assert_eq!(kept.as_bytes().as_ptr(), shown.as_bytes().as_ptr());
        assert!(reader.read_radio(&state(20, &logo)).is_none());
    }
}
