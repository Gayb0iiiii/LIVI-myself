// SPDX-FileCopyrightText: 2025-2026 Lasse Heitgres
// SPDX-License-Identifier: GPL-3.0-or-later
// Additional terms: see NOTICE

use std::collections::BTreeSet;

use livi_core_proto::state::{DeviceStatus, Front, Protocol, State, VideoPlayback};
use livi_ui_model::shell::{Look, look};
use slint::ComponentHandle;

use crate::dashboard_ui::{DashReader, DashView};
use crate::media::{MediaReader, MediaView, Radios};
use crate::{AppWindow, PhoneState, ProjectionState, settings_ui};
use livi_ui_model::dashboard::screens::secondary;
use livi_ui_model::mask::{Mask, Stream, mask};
use livi_ui_model::overlay;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProjectionInfo {
    active: Option<Protocol>,
    name: Option<String>,
    android: bool,
    wireless: bool,
}

impl ProjectionInfo {
    fn read(state: &State) -> Self {
        let active = state.sessions.active;
        let name = state
            .devices
            .iter()
            .find(|d| active.is_some() && d.status == DeviceStatus::Active && d.protocol == active)
            .and_then(|d| d.name.as_deref().or(d.model.as_deref()))
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(str::to_owned);
        let android = state.config.wireless_aa_enabled
            || state
                .devices
                .iter()
                .any(|d| d.protocol == Some(Protocol::Androidauto));
        Self {
            active,
            name,
            android,
            wireless: state.config.wireless_cp_enabled || state.config.wireless_aa_enabled,
        }
    }

    fn labels(&self, t: &livi_ui_model::i18n::Strings) -> (String, String, String) {
        let label = match self.active {
            Some(Protocol::Androidauto) => "Android Auto".to_owned(),
            Some(Protocol::Airplay) => "AirPlay".to_owned(),
            None if self.android => t.t("carplay.phone", "Phone"),
            _ => "CarPlay".to_owned(),
        };
        let (title, detail) = match self.active {
            Some(Protocol::Airplay) => (
                t.t("carplay.airplayConnected", "AirPlay connected"),
                self.name.clone().unwrap_or_default(),
            ),
            Some(_) => (
                t.with(
                    "carplay.starting",
                    "Starting {{service}}",
                    &[("service", &label)],
                ),
                self.name
                    .clone()
                    .unwrap_or_else(|| t.t("carplay.waiting", "Waiting for video…")),
            ),
            None if self.wireless => (
                if self.android {
                    t.t("carplay.connectPhone", "Connect your phone")
                } else {
                    t.t("carplay.connectIphone", "Connect your iPhone")
                },
                t.t(
                    "carplay.wireless",
                    "Choose a paired phone or connect via USB.",
                ),
            ),
            None if self.android => (
                t.t("carplay.connectPhone", "Connect your phone"),
                t.t("carplay.phoneUsb", "Use USB for CarPlay or Android Auto."),
            ),
            None => (
                t.t("carplay.connectIphone", "Connect your iPhone"),
                t.t("carplay.iphoneUsb", "Plug in via USB to start CarPlay."),
            ),
        };
        (label, title, detail)
    }

    pub fn apply(self, ui: &AppWindow) {
        let prompt = ui.global::<ProjectionState>();
        settings_ui::with_strings(|t| {
            let (label, title, detail) = self.labels(t);
            prompt.set_label(label.into());
            prompt.set_title(title.into());
            prompt.set_detail(detail.into());
            prompt.set_devices(t.t("settings.devices", "Devices").into());
        });
    }
}

pub enum Update {
    Media(MediaView),
    Radio(Box<Radios>),
    Dash(Box<DashView>),
    DashOn(livi_core_proto::state::Screen, Box<DashView>),
    Secondary(Vec<livi_ui_model::dashboard::screens::Secondary>),
    Front(Front),
    Phone(PhoneState),
    Projection(ProjectionInfo),
    SourceName(String),
    Look(Look),
    Kiosk(bool),
    Silent(bool),
    #[cfg(target_os = "macos")]
    Shape(u32, u32),
    Settings,
    Spectrum(Vec<f32>),
    Open(String),
    Key(String),
    Volume(livi_ui_model::overlay::Level),
    PhoneName(String),
    Camera(bool),
    MainMask(Option<Mask>),
    ViewArea(livi_core_proto::config::ViewArea),
    Fonts(Vec<String>),
    Video(Option<VideoPlayback>),
    Mirrored(bool),
    Held(bool),
    ScreenMm(Option<(u32, u32)>),
    Ask(
        Option<livi_core_proto::state::Interaction>,
        Box<livi_core_proto::state::Update>,
    ),
}

#[derive(Default)]
pub struct Follow {
    media: MediaReader,
    front: Option<Front>,
    phone: Option<PhoneState>,
    projection: Option<ProjectionInfo>,
    look: Option<Look>,
    kiosk: Option<bool>,
    silent: Option<bool>,
    #[cfg(target_os = "macos")]
    shape: Option<(u32, u32)>,
    dash: DashReader,
    others: Vec<(livi_core_proto::state::Screen, DashReader)>,
    secondary: Option<Vec<livi_ui_model::dashboard::screens::Secondary>>,
    volume: overlay::Volume,
    phones: overlay::Phone,
    started: bool,
    main_mask: Option<Option<Mask>>,
    view_area: Option<livi_core_proto::config::ViewArea>,
    fonts: Option<Vec<String>>,
    video: Option<Option<VideoPlayback>>,
    mirrored: Option<bool>,
    held: Option<bool>,
    screen_mm: Option<Option<(u32, u32)>>,
    ask: Option<(
        Option<livi_core_proto::state::Interaction>,
        livi_core_proto::state::Update,
    )>,
}

impl Follow {
    pub fn decode(&mut self, updates: &mut [Update]) {
        for update in updates {
            match update {
                Update::Media(m) => m.decode(),
                Update::Radio(r) => self.media.decode_radios(r),
                Update::Dash(d) | Update::DashOn(_, d) => d.decode(),
                _ => {}
            }
        }
    }

    pub fn changed(&mut self, keys: Option<&BTreeSet<String>>, state: &State) -> Vec<Update> {
        let all = keys.is_none_or(|k| k.contains(""));
        let hit = |key: &str| all || keys.is_some_and(|k| k.contains(key));
        let mut out = Vec::new();
        if hit("nowPlaying") || hit("sessions") {
            out.push(Update::Media(self.media.read(state)));
        }
        if (hit("dab") || hit("fm"))
            && let Some(r) = self.media.read_radio(state)
        {
            out.push(Update::Radio(Box::new(r)));
        }
        if hit("sessions") {
            let phone = if state.sessions.active.is_none() {
                PhoneState::None
            } else if state.sessions.video {
                PhoneState::Streaming
            } else {
                PhoneState::Connected
            };
            if self.phone != Some(phone) {
                self.phone = Some(phone);
                out.push(Update::Phone(phone));
            }
            let mirrored = state.sessions.active == Some(Protocol::Airplay);
            if self.mirrored != Some(mirrored) {
                self.mirrored = Some(mirrored);
                out.push(Update::Mirrored(mirrored));
            }
            let held = state.sessions.held;
            if self.held != Some(held) {
                self.held = Some(held);
                out.push(Update::Held(held));
            }
        }
        if hit("interaction") || hit("update") {
            let ask = (state.interaction.clone(), state.update.clone());
            if self.ask.as_ref() != Some(&ask) {
                out.push(Update::Ask(ask.0.clone(), Box::new(ask.1.clone())));
                self.ask = Some(ask);
            }
        }
        if hit("front") {
            let front = state.front.main;
            if self.front != Some(front) {
                self.front = Some(front);
                out.push(Update::Front(front));
            }
        }
        if hit("config") {
            let next = look(&state.config);
            if self.look.as_ref() != Some(&next) {
                self.look = Some(next.clone());
                out.push(Update::Look(next));
            }
            let area = state.config.view_area.main;
            if self.view_area != Some(area) {
                self.view_area = Some(area);
                out.push(Update::ViewArea(area));
            }
            let kiosk = state.config.kiosk.main;
            if self.kiosk != Some(kiosk) {
                self.kiosk = Some(kiosk);
                out.push(Update::Kiosk(kiosk));
            }
            let silent = state.config.disable_audio_output;
            if self.silent != Some(silent) {
                self.silent = Some(silent);
                out.push(Update::Silent(silent));
            }
            #[cfg(target_os = "macos")]
            {
                let size = |v: u32| (v > 0).then_some(v);
                let shape =
                    size(state.config.main_screen_width).zip(size(state.config.main_screen_height));
                if let Some((w, h)) = shape
                    && self.shape != shape
                {
                    self.shape = shape;
                    out.push(Update::Shape(w, h));
                }
            }
        }
        if hit("config") || hit("sessions") || hit("devices") {
            let next = ProjectionInfo::read(state);
            // Refresh a fallback source name without resetting the playback clock
            // on battery, reception and other unrelated device updates.
            if hit("devices")
                && !hit("nowPlaying")
                && !hit("sessions")
                && self.projection.as_ref().and_then(|p| p.name.as_ref()) != next.name.as_ref()
                && state
                    .now_playing
                    .app
                    .as_deref()
                    .is_none_or(|s| s.trim().is_empty())
            {
                out.push(Update::SourceName(next.name.clone().unwrap_or_default()));
            }
            if hit("config") || self.projection.as_ref() != Some(&next) {
                self.projection = Some(next.clone());
                out.push(Update::Projection(next));
            }
        }
        if hit("videoPlayback") {
            let next = state.video_playback;
            if self.video != Some(next) {
                self.video = Some(next);
                out.push(Update::Video(next));
            }
        }
        if hit("sessions") || hit("config") {
            let next = mask(state, Stream::Main);
            if self.main_mask != Some(next) {
                self.main_mask = Some(next);
                out.push(Update::MainMask(next));
            }
        }
        if hit("telemetry")
            || hit("config")
            || hit("cluster")
            || hit("navigation")
            || hit("sessions")
        {
            let dark = self.look.as_ref().is_none_or(|l| l.dark);
            out.push(Update::Dash(Box::new(self.dash.read(
                state,
                livi_core_proto::state::Screen::Main,
                dark,
            ))));
            let wanted = secondary(state);
            if self.secondary.as_ref() != Some(&wanted) {
                self.secondary = Some(wanted.clone());
                out.push(Update::Secondary(wanted.clone()));
            }
            self.others
                .retain(|(screen, _)| wanted.iter().any(|w| w.screen == *screen));
            for w in wanted.iter().filter(|w| w.dashboard) {
                let reader = match self.others.iter_mut().position(|(s, _)| *s == w.screen) {
                    Some(i) => &mut self.others[i].1,
                    None => {
                        self.others.push((w.screen, DashReader::default()));
                        &mut self.others.last_mut().expect("just pushed").1
                    }
                };
                out.push(Update::DashOn(
                    w.screen,
                    Box::new(reader.read(state, w.screen, dark)),
                ));
            }
        }
        if hit("system") {
            crate::clock::set_offset(state.system.utc_offset_minutes);
            let fonts = state.system.fonts.clone();
            if self.fonts.as_ref() != Some(&fonts) {
                self.fonts = Some(fonts.clone());
                out.push(Update::Fonts(fonts));
            }
            let mm = state.system.screen_mm;
            if self.screen_mm != Some(mm) {
                self.screen_mm = Some(mm);
                out.push(Update::ScreenMm(mm));
            }
        }
        if hit("cameras") {
            let found = !state.cameras.is_empty();
            out.push(Update::Camera(found));
        }
        if livi_ui_model::settings::STATE_READ
            .iter()
            .any(|key| hit(key))
        {
            out.push(Update::Settings);
        }
        if (hit("config") || hit("system"))
            && let Some(level) = self.volume.update(state)
        {
            out.push(Update::Volume(level));
        }
        if (hit("config") || hit("devices"))
            && let Some(name) = self.phones.update(state)
        {
            out.push(Update::PhoneName(name));
        }
        if keys.is_none()
            && !std::mem::replace(&mut self.started, true)
            && std::env::var_os("LIVI_UI_PAGE").is_none()
        {
            let start = &state.system.start_page;
            let start = if start.is_empty() { "/" } else { start };
            out.push(Update::Open(start.to_string()));
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use serde_json::Value;

    use super::*;

    #[test]
    fn prompt_tracks_protocol_without_assuming_video_or_reusing_an_old_name() {
        let t = livi_ui_model::i18n::Strings::new("en");
        let mut state = State::default();
        assert_eq!(
            ProjectionInfo::read(&state).labels(&t).1,
            "Connect your iPhone"
        );
        state
            .refresh(
                "devices",
                &serde_json::json!([
                    {"id":"1","name":"Phone 1","status":"active","protocol":"carplay"}
                ]),
            )
            .unwrap();
        state.sessions.active = Some(Protocol::Carplay);
        assert_eq!(ProjectionInfo::read(&state).labels(&t).2, "Phone 1");
        state.sessions.active = Some(Protocol::Airplay);
        let (_, title, detail) = ProjectionInfo::read(&state).labels(&t);
        assert_eq!(title, "AirPlay connected");
        assert!(detail.is_empty());
        state.sessions.active = Some(Protocol::Androidauto);
        assert_eq!(
            ProjectionInfo::read(&state).labels(&t).1,
            "Starting Android Auto"
        );
        state.sessions.active = None;
        state.config.wireless_cp_enabled = true;
        assert_eq!(
            ProjectionInfo::read(&state).labels(&t).2,
            "Choose a paired phone or connect via USB."
        );
        state.config.wireless_aa_enabled = true;
        assert_eq!(
            ProjectionInfo::read(&state).labels(&t).1,
            "Connect your phone"
        );
    }

    #[test]
    fn every_fixture_reads_into_the_typed_state() {
        let dir = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("fixtures");
        for entry in std::fs::read_dir(dir).unwrap() {
            let path = entry.unwrap().path();
            let partial: Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            let Value::Object(sections) = State::filled(partial) else {
                panic!("{} is not an object", path.display());
            };
            let mut state = State::default();
            for (section, value) in &sections {
                if let Err(e) = state.refresh(section, value) {
                    panic!("{} {section}: {e}", path.display());
                }
            }
        }
    }
}
