//! The Settings page.

use std::sync::{Arc, Mutex};

use eframe::egui::{self, pos2, vec2, Align, CornerRadius, Frame, Layout, Margin, Sense, Ui};

use super::follow::Follower;
use super::keybind::KeybindRecorder;
use super::theme::*;
use super::widgets::*;
use super::{send, set, Command, Snapshot};
use crate::config::Config;

/// A background call's answer, once it's there.
pub(super) type Pending<T> = Arc<Mutex<Option<Result<T, String>>>>;

#[derive(Default)]
pub struct SettingsPage {
    pub keybind: KeybindRecorder,
    /// Slider values while dragging (committed on release).
    seconds_drag: Option<f32>,
    gain_drag: Option<f32>,
    soundboard: SoundboardForm,
}

/// Settings → Soundboard (#76): the service address and upload key. The
/// servers themselves are on the Soundboards page.
#[derive(Default)]
struct SoundboardForm {
    /// The fields; `None` until first shown (then filled from the settings).
    url: Option<String>,
    key: String,
    /// The last "Save" check: the bot's name, or what went wrong.
    check: Option<Pending<String>>,
    announce: AnnounceForm,
}

/// Settings → Soundboard → Invite links channel (#94): where the bot posts an
/// invite link when it's added to a server. Stored in the service, so it's
/// shared by everyone using it.
#[derive(Default)]
struct AnnounceForm {
    /// The address it was loaded from (reload when it changes).
    loaded_from: String,
    loading: Option<Pending<AnnounceInfo>>,
    info: Option<AnnounceInfo>,
    /// The server picked in the first dropdown (index into `info.servers`).
    server: Option<usize>,
    /// That server's channels, once loaded.
    channels: Option<(String, Pending<Vec<crate::soundboard::Channel>>)>,
    saving: Option<Pending<crate::soundboard::Settings>>,
    error: Option<String>,
}

struct AnnounceInfo {
    settings: crate::soundboard::Settings,
    servers: Vec<crate::soundboard::Server>,
    /// Your Discord id; `None` when Discord isn't open.
    user: Option<String>,
}

impl SettingsPage {
    pub fn show(&mut self, ui: &mut Ui, snap: &Snapshot, theme: &Follower) {
        let cfg = &snap.cfg;
        text(ui, "Settings", 20.0, Weight::Bold, pal().header_primary);
        ui.add_space(20.0);

        // Hotkey
        section_label(ui, "Hotkey");
        self.keybind.show(ui, cfg.hotkey);
        ui.add_space(8.0);
        let hint = if let Some(h) = self.keybind.hint().map(str::to_string) {
            (h, pal().yellow)
        } else if let Some(e) = snap.hotkey_error.clone().filter(|_| !self.keybind.is_recording()) {
            (e, pal().red)
        } else if !snap.hotkey_registered && !self.keybind.is_recording() {
            (format!("{} is already used by another app. Pick a different combination.", cfg.hotkey), pal().red)
        } else {
            (
                format!(
                    "Saves the last {}s of Discord audio. Use Ctrl, Alt or Shift with a key, or an F-key on its own.",
                    cfg.seconds
                ),
                pal().header_secondary,
            )
        };
        text(ui, hint.0, 14.0, Weight::Regular, hint.1);

        divider(ui);

        // Recording
        section_label(ui, "Recording");
        let mut secs = self.seconds_drag.unwrap_or(cfg.seconds as f32);
        let desc = format!(
            "How much audio before the hotkey each clip contains; it also keeps the {} s after it. Applies after a restart.",
            crate::clip::AFTER_SECONDS
        );
        row(ui, "Clip length", &desc, |ui| {
            text(ui, format!("{} s", secs.round() as u32), 16.0, Weight::Semibold, pal().header_primary)
        });
        ui.add_space(8.0);
        let r = slider(ui, &mut secs, 5.0..=300.0, 5.0, true);
        if r.is_pointer_button_down_on() {
            self.seconds_drag = Some(secs);
        }
        if r.drag_stopped() || r.clicked() {
            self.seconds_drag = None;
            set(Command::SetSeconds(secs.round() as u32));
        }
        ui.add_space(6.0);
        // What's shared with Discord is always stereo; with separate tracks
        // the file in the folder is twice that.
        let shared = (secs.round() * cfg.format.stereo_bytes_per_sec()) as u64;
        let on_disk = if cfg.separate_tracks && cfg.mic && cfg.format.dual_track() {
            format!(" ({} in the folder with separate tracks)", size_text(shared * 2))
        } else {
            String::new()
        };
        let size = size_text(shared);
        if shared > 10 * 1024 * 1024 {
            text(
                ui,
                format!("≈ {size} per clip{on_disk}: over Discord's 10 MB upload limit without Nitro."),
                14.0,
                Weight::Regular,
                pal().yellow,
            );
        } else {
            text(ui, format!("≈ {size} per clip{on_disk}."), 14.0, Weight::Regular, pal().text_muted);
        }

        ui.add_space(24.0);
        format_picker(ui, cfg);

        ui.add_space(24.0);
        let mic_desc = if snap.mic == "unavailable" {
            "Mix your own voice into clips. No microphone was found when the app started."
        } else {
            "Mix your own voice into clips. Applies after a restart."
        };
        if row(ui, "Record my microphone", mic_desc, |ui| toggle(ui, cfg.mic)).clicked() {
            set(Command::SetMic(!cfg.mic));
        }

        ui.add_space(24.0);
        mic_picker(ui, snap);

        ui.add_space(24.0);
        let dual = cfg.format.dual_track();
        let tracks_desc = if !dual {
            "MP3 can't hold separate tracks, so clips are saved as one mix. Pick Opus, FLAC or WAV to keep them apart."
        } else if cfg.mic {
            "Saves other people and your voice as separate tracks in each clip, so you can share just one of \
             them later. Clips get about twice as big; copying a clip still gives Discord a normal mix."
        } else {
            "Only used while your microphone is recorded."
        };
        let tracks_toggle = |ui: &mut Ui| toggle_enabled(ui, cfg.separate_tracks && dual, dual);
        if row(ui, "Keep Discord and mic as separate tracks", tracks_desc, tracks_toggle).clicked() && dual {
            set(Command::SetSeparateTracks(!cfg.separate_tracks));
        }

        ui.add_space(24.0);
        let mut gain = self.gain_drag.unwrap_or(cfg.mic_gain.min(4.0));
        row(ui, "Microphone volume", "How loud your voice is in clips, relative to everyone else.", |ui| {
            text(ui, format!("{}%", (gain * 100.0).round() as u32), 16.0, Weight::Semibold, pal().header_primary)
        });
        ui.add_space(8.0);
        let r = slider(ui, &mut gain, 0.0..=4.0, 0.05, cfg.mic);
        if r.is_pointer_button_down_on() {
            self.gain_drag = Some(gain);
        }
        if r.drag_stopped() || r.clicked() {
            self.gain_drag = None;
            set(Command::SetMicGain(gain));
        }

        ui.add_space(24.0);
        // #66 / #67: who talked when, from Discord's voice status.
        let speakers_desc = "Records who talks when in each clip, shown under the waveform in Edit. \
            Reads only Discord's voice status, never your login. Turning it on applies after a restart.";
        if row(ui, "Show who's talking", speakers_desc, |ui| toggle(ui, cfg.speakers)).clicked() {
            set(Command::SetSpeakers(!cfg.speakers));
        }

        divider(ui);

        section_label(ui, "Soundboard");
        self.soundboard.show(ui, cfg);

        divider(ui);

        // Saving
        section_label(ui, "Clips folder");
        folder_field(ui, cfg);
        ui.add_space(24.0);
        if row(
            ui,
            "Copy clips to the clipboard",
            "Press Ctrl+V in a Discord chat right after saving to send the clip.",
            |ui| toggle(ui, cfg.clipboard),
        )
        .clicked()
        {
            set(Command::SetClipboard(!cfg.clipboard));
        }
        ui.add_space(24.0);
        if row(
            ui,
            "Show notifications",
            "Pop up a notification each time a clip is saved. Problems are always shown.",
            |ui| toggle(ui, cfg.notifications),
        )
        .clicked()
        {
            set(Command::SetNotifications(!cfg.notifications));
        }

        divider(ui);

        // Startup
        section_label(ui, "Startup");
        use crate::autostart::State;
        let on = snap.autostart == State::On;
        let other;
        let desc = match &snap.autostart {
            State::OtherCopy(path) => {
                other = format!(
                    "Windows currently starts a different copy: {}. Turn this on to start this one instead.",
                    path.display()
                );
                other.as_str()
            }
            State::DisabledByWindows => {
                "Switched off in Task Manager's Startup apps. Turn it on here to start Discord Clip again."
            }
            _ => "Start Discord Clip in the tray when you sign in, so it's always ready to save a clip.",
        };
        if row(ui, "Start with Windows", desc, |ui| toggle(ui, on)).clicked() {
            set(Command::SetAutostart(!on));
        }

        divider(ui);

        section_label(ui, "Appearance");
        theme_picker(ui, &snap.cfg, theme);

        divider(ui);

        // Advanced
        section_label(ui, "Advanced");
        text(
            ui,
            "Settings are stored in config.ini. If you edit it by hand, reload it to apply your changes.",
            14.0,
            Weight::Regular,
            pal().header_secondary,
        );
        ui.add_space(12.0);
        ui.horizontal(|ui| {
            if button(ui, "Open settings file", ButtonKind::Secondary).clicked() {
                send(Command::OpenConfigFile);
            }
            if button(ui, "Reload settings file", ButtonKind::Secondary).clicked() {
                send(Command::Restart);
            }
            if button(ui, "Open log", ButtonKind::Secondary).clicked() {
                send(Command::OpenLog);
            }
        });
    }
}

fn folder_field(ui: &mut Ui, cfg: &Config) {
    let width = ui.available_width();
    ui.allocate_ui_with_layout(vec2(width, 40.0), Layout::right_to_left(Align::Center), |ui| {
        if button_sized(ui, "Open", ButtonKind::Secondary, 40.0).clicked() {
            send(Command::OpenFolder);
        }
        if button_sized(ui, "Change", ButtonKind::Primary, 40.0).clicked() {
            send(Command::PickFolder);
        }
        let (rect, resp) = ui.allocate_exact_size(vec2(ui.available_width(), 40.0), Sense::hover());
        let path = cfg.out_dir.display().to_string();
        let painter = ui.painter();
        painter.rect_filled(rect, CornerRadius::same(4), pal().bg_tertiary);
        let inner = rect.shrink2(vec2(10.0, 0.0));
        let galley = painter.layout_no_wrap(path.clone(), font(15.0, Weight::Regular), pal().text_normal);
        // Too long: show the end of the path, which is the useful part.
        let x = if galley.size().x > inner.width() { inner.right() - galley.size().x } else { inner.left() };
        painter
            .with_clip_rect(inner)
            .galley(pos2(x, rect.center().y - galley.size().y / 2.0), galley, pal().text_normal);
        resp.on_hover_text(path);
    });
}

/// Floating bar like Discord's "You have unsaved changes".
pub fn restart_bar(ui: &mut Ui) {
    egui::Panel::bottom("restart")
        .resizable(false)
        .show_separator_line(false)
        .frame(Frame::new().inner_margin(Margin { left: 40, right: 40, top: 0, bottom: 20 }))
        .show(ui, |ui| {
            ui.set_max_width(ui.available_width().min(700.0));
            Frame::new()
                .fill(pal().bg_floating)
                .corner_radius(CornerRadius::same(6))
                .inner_margin(Margin { left: 16, right: 10, top: 10, bottom: 10 })
                .show(ui, |ui| {
                    let width = ui.available_width();
                    ui.allocate_ui_with_layout(vec2(width, 32.0), Layout::right_to_left(Align::Center), |ui| {
                        if button(ui, "Restart now", ButtonKind::Success).clicked() {
                            send(Command::Restart);
                        }
                        ui.add_space(8.0);
                        ui.with_layout(Layout::left_to_right(Align::Center), |ui| {
                            text(
                                ui,
                                "Restart to apply your recording changes.",
                                15.0,
                                Weight::Semibold,
                                pal().text_normal,
                            );
                        });
                    });
                });
        });
}

/// "0.24 MB" below 1 MB (two decimals, so small formats don't all say
/// "0.2 MB"), else "5.8 MB".
fn size_text(bytes: u64) -> String {
    let mb = bytes as f32 / 1_000_000.0;
    if mb < 1.0 {
        format!("{mb:.2} MB")
    } else {
        format!("{mb:.1} MB")
    }
}

/// The Format dropdown (#8): each option says how big a 30 s clip gets, and
/// badges mark the smallest and largest and the ones without separate tracks.
fn format_picker(ui: &mut Ui, cfg: &Config) {
    use crate::audio::Format;
    text(ui, "Format", 16.0, Weight::Semibold, pal().header_primary);
    ui.add_space(4.0);
    text(
        ui,
        "What new clips are saved as. Opus and MP3 are small enough for long clips; FLAC and WAV keep every detail.",
        14.0,
        Weight::Regular,
        pal().header_secondary,
    );
    ui.add_space(8.0);
    let options: Vec<String> = Format::ALL
        .iter()
        .map(|f| format!("{} · ≈ {} per 30 s", f.label(), size_text((30.0 * f.stereo_bytes_per_sec()) as u64)))
        .collect();
    let badges: Vec<Option<Badge>> = Format::ALL
        .iter()
        .map(|f| match f {
            Format::Opus => Some(("Exceptionally small", GREEN_BTN)),
            Format::Mp3Low | Format::Mp3High => Some(("No dual track", rgb(0x6D, 0x6F, 0x78))),
            Format::Wav => Some(("Exceptionally large", RED_BTN)),
            Format::Flac => None,
        })
        .collect();
    let selected = Format::ALL.iter().position(|f| *f == cfg.format);
    let (_, picked) = dropdown_with_badges(ui, "clip-format", &options, &badges, selected, true);
    if let Some(i) = picked {
        if Some(i) != selected {
            set(Command::SetFormat(Format::ALL[i]));
        }
    }
}

/// Which microphone to record: Windows' default communications device, or
/// a specific one (kept even while it's unplugged).
fn mic_picker(ui: &mut Ui, snap: &Snapshot) {
    let cfg = &snap.cfg;
    text(ui, "Microphone", 16.0, Weight::Semibold, pal().header_primary);
    ui.add_space(4.0);
    let (desc, color) = if snap.mic == "fallback" {
        ("The selected microphone isn't connected, so your default communications microphone is recorded instead.", pal().yellow)
    } else {
        ("The mic you talk into on Discord. Applies after a restart.", pal().header_secondary)
    };
    text(ui, desc, 14.0, Weight::Regular, color);
    ui.add_space(8.0);

    let default_name = snap.mics.iter().find(|m| m.is_default).map(|m| m.name.as_str());
    let mut options = vec![match default_name {
        Some(name) => format!("Default communications device ({name})"),
        None => "Default communications device".to_string(),
    }];
    let mut ids = vec![String::new()];
    for m in &snap.mics {
        options.push(m.name.clone());
        ids.push(m.id.clone());
    }
    if !cfg.mic_device.is_empty() && !ids.contains(&cfg.mic_device) {
        options.push("Selected microphone (not connected)".to_string());
        ids.push(cfg.mic_device.clone());
    }
    let selected = ids.iter().position(|id| *id == cfg.mic_device);
    let (resp, picked) = dropdown(ui, "mic-device", &options, selected, cfg.mic);
    if resp.clicked() {
        // Pick up mics plugged in since the list was read.
        send(Command::RefreshMics);
    }
    if let Some(i) = picked {
        if Some(i) != selected {
            set(Command::SetMicDevice(ids[i].clone()));
        }
    }
}

/// Settings → Theme (#37): follow Discord, or always Dark / Light.
fn theme_picker(ui: &mut Ui, cfg: &Config, follower: &Follower) {
    use crate::config::ThemeMode;
    text(ui, "Theme", 16.0, Weight::Semibold, pal().header_primary);
    ui.add_space(4.0);
    let desc = match cfg.theme {
        ThemeMode::Discord => follower.describe(),
        _ => "Follow Discord uses the theme you picked in Discord, including Nitro themes.".to_string(),
    };
    text(ui, desc, 14.0, Weight::Regular, pal().header_secondary);
    ui.add_space(8.0);
    let options: Vec<String> = ThemeMode::ALL.iter().map(|t| t.label().to_string()).collect();
    let selected = ThemeMode::ALL.iter().position(|t| *t == cfg.theme);
    let (_, picked) = dropdown(ui, "theme", &options, selected, true);
    if let Some(i) = picked {
        if Some(i) != selected {
            set(Command::SetTheme(ThemeMode::ALL[i]));
        }
    }
}

/// Where the setup guide for a group's soundboard service lives.
const SOUNDBOARD_GUIDE: &str = "https://github.com/Nikibudd/discord-clip/blob/main/worker/README.md";

/// Discord's link colour.
const LINK: egui::Color32 = rgb(0x00, 0xA8, 0xFC);

/// Runs `f` on a worker thread; its answer lands in the returned slot.
pub(super) fn spawn_call<T: Send + 'static>(ctx: &egui::Context, f: impl FnOnce() -> anyhow::Result<T> + Send + 'static) -> Pending<T> {
    let slot: Pending<T> = Arc::new(Mutex::new(None));
    let (out, ctx) = (slot.clone(), ctx.clone());
    std::thread::spawn(move || {
        let r = f().map_err(|e| format!("{e:#}"));
        *out.lock().unwrap() = Some(r);
        ctx.request_repaint();
    });
    slot
}

/// An answer that's already there (e.g. a mistake found before calling).
pub(super) fn answered<T>(r: Result<T, String>) -> Pending<T> {
    Arc::new(Mutex::new(Some(r)))
}

impl SoundboardForm {
    fn show(&mut self, ui: &mut Ui, cfg: &Config) {
        text(
            ui,
            "Upload clips straight to your group's soundboard servers. Your group hosts a small soundboard \
             service for this (free on Cloudflare); whoever set it up gives you its address and key.",
            14.0,
            Weight::Regular,
            pal().header_secondary,
        );
        ui.add_space(4.0);
        if ui.link(egui::RichText::new("How to set one up").color(LINK)).clicked() {
            send(Command::OpenUrl(SOUNDBOARD_GUIDE.to_string()));
        }
        ui.add_space(12.0);

        if self.url.is_none() {
            // First time shown: fill in what's saved.
            self.url = Some(cfg.soundboard_url.clone());
            self.key = crate::secret::upload_key().unwrap_or_default();
        }
        let w = ui.available_width();
        text(ui, "Service address", 16.0, Weight::Semibold, pal().header_primary);
        ui.add_space(6.0);
        text_field(ui, self.url.as_mut().unwrap(), "https://name.you.workers.dev", false, w);
        ui.add_space(12.0);
        text(ui, "Upload key", 16.0, Weight::Semibold, pal().header_primary);
        ui.add_space(6.0);
        text_field(ui, &mut self.key, "Only if your group uses one", true, w);
        ui.add_space(12.0);

        ui.horizontal(|ui| {
            if button(ui, "Save and test", ButtonKind::Primary).clicked() {
                self.save(ui.ctx(), cfg);
            }
            if !cfg.soundboard_url.is_empty() && button(ui, "Turn off", ButtonKind::Secondary).clicked() {
                set(Command::SetSoundboardUrl(String::new()));
                if let Err(e) = crate::secret::set_upload_key("") {
                    crate::log!("removing the soundboard key failed: {e:#}");
                }
                self.url = Some(String::new());
                self.key.clear();
                self.check = None;
            }
        });
        if let Some(check) = &self.check {
            ui.add_space(8.0);
            match &*check.lock().unwrap() {
                None => status_line(ui, None, "Checking…", pal().text_muted),
                Some(Ok(bot)) => status_line(ui, Some(GREEN_BTN), &format!("Connected to the bot {bot}."), pal().text_normal),
                Some(Err(e)) => status_line(ui, Some(pal().red), e, pal().red),
            }
        }

        if !cfg.soundboard_url.is_empty() {
            ui.add_space(8.0);
            text(ui, "Your servers, their free slots and adding the bot to more are on the Soundboards page.", 14.0, Weight::Regular, pal().text_muted);
        }
        if let Some(service) = crate::soundboard::Service::configured(cfg) {
            ui.add_space(20.0);
            self.announce.show(ui, service, &cfg.soundboard_url);
        }
    }

    /// Saves the address and key, then checks the service answers.
    fn save(&mut self, ctx: &egui::Context, cfg: &Config) {
        // A new key may unlock the settings: load them again.
        self.announce = AnnounceForm::default();
        let url = match crate::config::validate_soundboard_url(self.url.as_deref().unwrap_or("")) {
            Ok(u) => u,
            Err(e) => {
                self.check = Some(answered(Err(format!("{e:#}"))));
                return;
            }
        };
        if url != cfg.soundboard_url {
            set(Command::SetSoundboardUrl(url.clone()));
        }
        self.url = Some(url.clone());
        let key = self.key.trim().to_string();
        if let Err(e) = crate::secret::set_upload_key(&key) {
            self.check = Some(answered(Err(format!("Couldn't save the key: {e:#}"))));
            return;
        }
        self.check = match crate::soundboard::Service::new(&url, Some(key)) {
            Some(service) => Some(spawn_call(ctx, move || service.check())),
            None => None, // turned off
        };
    }
}

impl AnnounceForm {
    fn show(&mut self, ui: &mut Ui, service: crate::soundboard::Service, url: &str) {
        text(ui, "Invite links channel", 16.0, Weight::Semibold, pal().header_primary);
        ui.add_space(4.0);
        text(
            ui,
            "When the bot is added to a new server, it posts an invite link to that server here. \
             Saved in the soundboard service, so it's the same for everyone in your group.",
            14.0,
            Weight::Regular,
            pal().header_secondary,
        );
        ui.add_space(8.0);

        if self.loaded_from != url {
            *self = AnnounceForm { loaded_from: url.to_string(), ..Default::default() };
        }
        if self.info.is_none() && self.loading.is_none() {
            let service = service.clone();
            self.loading = Some(spawn_call(ui.ctx(), move || {
                let settings = service.settings()?;
                let servers = if settings.available { service.servers()? } else { Vec::new() };
                let user = crate::discord_voice::ask_own_id();
                Ok(AnnounceInfo { settings, servers, user })
            }));
        }
        self.poll();
        if let Some(e) = &self.error {
            status_line(ui, Some(pal().red), e, pal().red);
            ui.add_space(8.0);
        }
        let Some(info) = &self.info else {
            if self.loading.is_some() {
                status_line(ui, None, "Loading…", pal().text_muted);
            }
            return;
        };
        // A copy, so picking can change the form (it's small).
        let info = AnnounceInfo { settings: info.settings.clone(), servers: info.servers.clone(), user: info.user.clone() };

        if !info.settings.available {
            text(
                ui,
                "Your group's soundboard service can't do this yet. Whoever set it up can turn it on (see the setup guide).",
                14.0,
                Weight::Regular,
                pal().text_muted,
            );
            return;
        }
        let current = info.settings.announce_channel.clone();
        match &current {
            None => status_line(ui, None, "Off: invite links aren't posted.", pal().text_muted),
            Some(c) if c.missing => {
                status_line(ui, Some(pal().yellow), "The bot can't see the chosen channel any more. Pick another one.", pal().yellow)
            }
            Some(c) => {
                let at = match (&c.name, &c.guild_name) {
                    (Some(n), Some(g)) => format!("Posts in #{n} on {g}."),
                    (Some(n), None) => format!("Posts in #{n}."),
                    _ => format!("Posts in channel {}.", c.id),
                };
                status_line(ui, Some(GREEN_BTN), &at, pal().text_normal);
            }
        }
        if current.is_some() && !info.settings.events {
            ui.add_space(4.0);
            text(
                ui,
                "Discord isn't sending the service its events yet, so nothing gets posted. See the setup guide.",
                14.0,
                Weight::Regular,
                pal().yellow,
            );
        }
        ui.add_space(8.0);
        let Some(user) = info.user.clone() else {
            text(ui, "Open Discord to change it: the app needs it to know who you are.", 14.0, Weight::Regular, pal().text_muted);
            return;
        };
        let saving = self.saving.is_some();

        // Server: "Off", then the bot's servers.
        let mut options = vec!["Off".to_string()];
        options.extend(info.servers.iter().map(|s| s.name.clone()));
        let current_server = current.as_ref().and_then(|c| c.guild_id.as_deref());
        let server = self.server.or_else(|| info.servers.iter().position(|s| Some(s.id.as_str()) == current_server));
        let selected = Some(server.map_or(0, |i| i + 1));
        let (_, picked) = dropdown(ui, "announce-server", &options, selected, !saving);
        match picked {
            Some(0) if current.is_some() || self.server.is_some() => {
                self.server = None;
                self.channels = None;
                let service = service.clone();
                self.saving = Some(spawn_call(ui.ctx(), move || service.set_announce_channel(None, &user)));
                return;
            }
            Some(i) if i > 0 && Some(i - 1) != server => self.server = Some(i - 1),
            _ => {}
        }

        // Channel: that server's text channels the bot can post in.
        let Some(server) = self.server.or(server) else { return };
        let server_id = info.servers[server].id.clone();
        if self.channels.as_ref().is_none_or(|(id, _)| *id != server_id) {
            let (service, user, id) = (service.clone(), user.clone(), server_id.clone());
            self.channels = Some((server_id.clone(), spawn_call(ui.ctx(), move || service.channels(&id, &user))));
        }
        ui.add_space(8.0);
        let (_, pending) = self.channels.as_ref().unwrap();
        let answer = pending.lock().unwrap();
        match &*answer {
            None => status_line(ui, None, "Loading channels…", pal().text_muted),
            Some(Err(e)) => status_line(ui, Some(pal().red), e, pal().red),
            Some(Ok(list)) if list.is_empty() => {
                text(ui, "The bot can't send messages in any channel there.", 14.0, Weight::Regular, pal().yellow);
            }
            Some(Ok(list)) => {
                let names: Vec<String> = list.iter().map(|c| format!("#{}", c.name)).collect();
                let selected = list.iter().position(|c| current.as_ref().is_some_and(|cur| cur.id == c.id));
                let (_, picked) = dropdown(ui, "announce-channel", &names, selected, !saving);
                if let Some(i) = picked.filter(|i| Some(*i) != selected) {
                    let (service, id) = (service.clone(), list[i].id.clone());
                    drop(answer);
                    self.saving = Some(spawn_call(ui.ctx(), move || service.set_announce_channel(Some(&id), &user)));
                    return;
                }
            }
        }
        drop(answer);
        if saving {
            ui.add_space(4.0);
            status_line(ui, None, "Saving…", pal().text_muted);
        }
    }

    /// Takes the answers of the load and a save in progress.
    fn poll(&mut self) {
        if let Some(done) = self.loading.as_ref().and_then(|p| p.lock().unwrap().take()) {
            self.loading = None;
            match done {
                Ok(info) => self.info = Some(info),
                Err(e) => self.error = Some(format!("Couldn't load the invite links channel: {e}")),
            }
        }
        if let Some(done) = self.saving.as_ref().and_then(|p| p.lock().unwrap().take()) {
            self.saving = None;
            match done {
                Ok(settings) => {
                    if let Some(info) = &mut self.info {
                        info.settings = settings;
                    }
                    self.error = None;
                }
                Err(e) => self.error = Some(format!("Couldn't save the channel: {e}")),
            }
        }
    }
}
