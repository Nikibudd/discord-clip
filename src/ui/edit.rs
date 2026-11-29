//! The Edit dialog (#31): a Discord-style modal to trim a clip and set the
//! volume of its tracks. Clips with separate tracks show a waveform per track
//! (Discord, Mic) with a volume slider each; the trim handles span both.
//! Save replaces the clip, Save as new clip keeps it.
//!
//! The dialog only picks the selection and volumes; the Clips page writes
//! the files.
//!
//! Under the waveform, the people who talk in the clip (#67): a row each
//! with their profile picture and name, and a dot where they start and stop
//! talking, joined by a line, on the waveform's time axis.

use std::time::Duration;

use eframe::egui::{self, pos2, vec2, Align, Color32, CornerRadius, CursorIcon, Frame, Layout, Margin, Rect, Sense, Stroke, Ui};

use super::avatars::Avatars;
use super::clips::{clock, clock_precise, megabytes, play_button, today, when};
use super::theme::*;
use super::widgets::*;
use crate::library::{self, ClipFile};
use crate::player::Playback;
use crate::speakers::{ClipSpeakers, Users, YOU};
use crate::volumes::Volumes;

/// Room left of the waveform for the people's pictures and names (#67).
const GUTTER: f32 = 132.0;
const PERSON_ROW: f32 = 26.0;
/// Rows shown before the list scrolls.
const MAX_ROWS: usize = 6;

/// Bars in the dialog's waveforms (cards use `library::WAVEFORM_BARS`).
const BARS: usize = 160;
/// The shortest selection, in seconds.
const MIN_SECONDS: f32 = 0.25;
/// Discord's upload limit without Nitro.
const DISCORD_LIMIT: u64 = 10 * 1024 * 1024;
/// Height of the waveform of a clip with one track, and of each of two.
const ONE_TRACK_HEIGHT: f32 = 104.0;
const TWO_TRACK_HEIGHT: f32 = 68.0;
const TRACK_GAP: f32 = 6.0;
const TRACK_NAMES: [&str; 2] = ["Discord", "Mic"];
/// The volume lines (#96).
const LINE_COLOR: Color32 = rgb(0xF0, 0xB2, 0x32);
/// Discord's link colour.
const LINK: Color32 = rgb(0x00, 0xA8, 0xFC);
/// Dragging a line this close to 100% snaps to it.
const SNAP: f32 = 0.04;

/// Height of `gain` on a volume line drawn in `bars`: bottom 0%, top 200%.
fn y_of(bars: Rect, gain: f32) -> f32 {
    bars.bottom() - (gain / Volumes::MAX).clamp(0.0, 1.0) * bars.height()
}

/// The gain at height `y` in `bars` (see `y_of`), snapping to 100%.
fn gain_at(bars: Rect, y: f32) -> f32 {
    let g = ((bars.bottom() - y) / bars.height().max(1.0) * Volumes::MAX).clamp(0.0, Volumes::MAX);
    if (g - 1.0).abs() < SNAP {
        1.0
    } else {
        g
    }
}

fn percent(gain: f32) -> String {
    format!("{}%", (gain * 100.0).round() as u32)
}

pub struct EditDialog {
    clip: ClipFile,
    /// Waveform per track: one, or two (Discord, mic).
    tracks: Vec<Vec<f32>>,
    seconds: f32,
    /// Selection, 0..=1 of the clip.
    start: f32,
    end: f32,
    /// Volumes of the tracks (#7) as set in the dialog, and as stored.
    volumes: Volumes,
    stored_volumes: Volumes,
    /// A keyframe being dragged on a volume line (#96).
    line_drag: Option<LineDrag>,
    /// The mouse button went down on a volume line, so the press isn't
    /// also a click on the waveform (seeking).
    line_press: bool,
    player: Option<Playback>,
    error: Option<String>,
    /// Opened from Make Discord-ready on a clip that's too long (#25).
    soundboard: bool,
    /// Who talked when (#66), if it was recorded.
    speakers: Option<ClipSpeakers>,
    /// Names as last stored; Discord's current ones win when it has them.
    users: Users,
    avatars: Avatars,
    /// The waveform's x for 0 and 1 of the clip, last frame.
    x_range: (f32, f32),
    /// Where the waveform drew the playhead (0..=1), for the people rows.
    head: Option<f32>,
}

/// What the user chose in the dialog.
pub enum Choice {
    Cancel,
    /// Replace the clip with the selection (if it's trimmed) and store the volumes.
    Save { start: f32, end: f32, volumes: Volumes },
    /// Save the selection as a new clip with these volumes.
    SaveNew { start: f32, end: f32, volumes: Volumes },
}

#[derive(Clone, Copy)]
enum Handle {
    Start,
    End,
}

#[derive(Clone, Copy, Debug)]
struct LineDrag {
    track: usize,
    key: usize,
}

/// What's under the mouse on the volume lines (#96).
#[derive(Clone, Copy, Debug)]
enum LineHit {
    /// A keyframe: track, index.
    Key(usize, usize),
    /// The line itself, between keyframes: track, seconds.
    Line(usize, f32),
}

impl EditDialog {
    pub fn open(clip: &ClipFile, volumes: Volumes) -> anyhow::Result<EditDialog> {
        let a = library::analyze_tracks(&clip.path, BARS)?;
        Ok(EditDialog {
            clip: clip.clone(),
            tracks: a.tracks,
            seconds: a.seconds.max(0.01),
            start: 0.0,
            end: 1.0,
            stored_volumes: volumes.clone(),
            line_drag: None,
            line_press: false,
            volumes,
            player: None,
            error: None,
            soundboard: false,
            speakers: load_speakers(clip),
            users: crate::speakers::load_users(),
            avatars: Avatars::default(),
            x_range: (0.0, 1.0),
            head: None,
        })
    }

    /// For a clip too long for the soundboard (#25): the selection starts as
    /// its last few seconds (where the moment usually is, since a clip ends
    /// when the hotkey is pressed), with a note on what to do.
    pub fn open_for_soundboard(clip: &ClipFile, volumes: Volumes) -> anyhow::Result<EditDialog> {
        let mut d = EditDialog::open(clip, volumes)?;
        d.soundboard = true;
        d.start = (1.0 - library::SOUNDBOARD_MAX_SECONDS / d.seconds).max(0.0);
        Ok(d)
    }

    pub fn clip(&self) -> &ClipFile {
        &self.clip
    }

    /// Shown after a save failed, so the user can try again.
    pub fn set_error(&mut self, e: String) {
        self.error = Some(e);
    }

    fn trimmed(&self) -> bool {
        self.start > 0.0 || self.end < 1.0
    }

    /// The volumes for the saved clip: the volume lines (#96) start where the
    /// selection does.
    fn saved_volumes(&self) -> Volumes {
        if self.trimmed() {
            self.volumes.trimmed(self.start * self.seconds, self.end * self.seconds)
        } else {
            self.volumes.clone()
        }
    }

    /// Anything to save?
    fn changed(&self) -> bool {
        self.trimmed() || self.volumes != self.stored_volumes
    }

    /// Draws the dialog; returns the user's choice once they make one.
    pub fn show(&mut self, ctx: &egui::Context) -> Option<Choice> {
        self.update_playback(ctx);
        // Space plays or pauses the selection, as on the Clips page (#47).
        // Taken out of the input so it doesn't also press a focused button.
        let space = |e: &egui::Event| {
            matches!(e, egui::Event::Key { key: egui::Key::Space, pressed: true, repeat: false, modifiers, .. } if modifiers.is_none())
        };
        if !ctx.text_edit_focused() && ctx.input(|i| i.events.iter().any(space)) {
            ctx.input_mut(|i| i.events.retain(|e| !space(e)));
            self.toggle_play();
        }
        let mut choice = None;
        let screen = ctx.content_rect();
        // Wider by the people column, so the waveform keeps its size (#67).
        let widest = if self.speakers.is_some() { 680.0 + GUTTER } else { 680.0 };
        let width = (screen.width() - 80.0).clamp(320.0, widest);
        let modal = egui::Modal::new(egui::Id::unique("edit-dialog"))
            .backdrop_color(Color32::from_black_alpha(170))
            .frame(Frame::new().fill(pal().bg_primary).corner_radius(CornerRadius::same(8)).inner_margin(Margin::same(20)))
            .show(ctx, |ui| {
                ui.set_width(width);
                ui.spacing_mut().item_spacing = vec2(8.0, 0.0);
                self.contents(ui, &mut choice);
            });
        // Esc always cancels; a click outside only when there's nothing to
        // lose, so a stray click doesn't throw away edits. (`should_close`
        // consumes the Esc key press, so it can't be checked afterwards.)
        let stray_click = modal.backdrop_response.clicked() && self.changed();
        if choice.is_none() && !stray_click && modal.should_close() {
            choice = Some(Choice::Cancel);
        }
        if choice.is_some() {
            self.player = None; // stop playing
            // Keep names Discord told us while the dialog was open (renames).
            if let Some(s) = &self.speakers {
                let ids: Vec<String> = s.segments.iter().filter_map(|g| g.who.clone()).filter(|w| w != YOU).collect();
                if let Err(e) = crate::speakers::remember_users(&ids) {
                    crate::log!("saving names: {e:#}");
                }
            }
        }
        choice
    }

    fn contents(&mut self, ui: &mut Ui, choice: &mut Option<Choice>) {
        let max = library::SOUNDBOARD_MAX_SECONDS;
        text(ui, "Edit clip", 20.0, Weight::Bold, pal().header_primary);
        ui.add_space(4.0);
        let title = self.clip.name.clone().or_else(|| self.clip.saved.map(|s| when(s, today()))).unwrap_or_default();
        text(ui, format!("{title} · {}", clock(self.seconds)), 14.0, Weight::Regular, pal().header_secondary);
        if self.soundboard {
            ui.add_space(8.0);
            text(
                ui,
                format!("Discord's soundboard takes {max} seconds at most. Select the part to keep and Save, then Make Discord-ready."),
                14.0,
                Weight::Regular,
                pal().text_normal,
            );
        }
        ui.add_space(16.0);

        self.waveform(ui);
        ui.add_space(4.0);
        text(
            ui,
            "Drag the yellow volume line up or down to change the volume there. Drag a point to move it; right-click it to remove it.",
            13.0,
            Weight::Regular,
            pal().text_muted,
        );
        self.people(ui);
        ui.add_space(14.0);

        // Play selection, and how long / big the result is.
        let selected = (self.end - self.start) * self.seconds;
        let bytes = ((self.end - self.start) as f64 * self.clip.size as f64) as u64;
        let width = ui.available_width();
        ui.allocate_ui_with_layout(vec2(width, 36.0), Layout::left_to_right(Align::Center), |ui| {
            let playing = self.player.as_ref().is_some_and(|p| !p.is_paused());
            let (rect, resp) = ui.allocate_exact_size(vec2(36.0, 36.0), Sense::click());
            let resp = resp.on_hover_cursor(CursorIcon::PointingHand);
            play_button(ui, rect.center(), playing, resp.hovered());
            let label = ui.add(egui::Label::new(egui::RichText::new(if playing { "Pause" } else { "Play selection" }).font(font(15.0, Weight::Semibold)).color(pal().text_normal)).sense(Sense::click()));
            if resp.clicked() || label.clicked() {
                self.toggle_play();
            }
            ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                let summary = format!("{} selected · {}", clock_precise(selected), megabytes(bytes));
                let (msg, color) = if self.soundboard && selected > max + 0.005 {
                    (format!("{summary}: over the soundboard's {max} s"), pal().yellow)
                } else if bytes > DISCORD_LIMIT {
                    (format!("{summary}: over Discord's 10 MB limit"), pal().yellow)
                } else {
                    (summary, pal().header_secondary)
                };
                text(ui, msg, 14.0, Weight::Semibold, color);
            });
        });

        if self.tracks.len() > 1 {
            ui.add_space(12.0);
            self.volume_sliders(ui);
        }

        if let Some(e) = &self.error {
            ui.add_space(10.0);
            text(ui, e.as_str(), 14.0, Weight::Regular, pal().red);
        }

        // Footer, like Discord's modals: darker strip with the buttons on the right.
        ui.add_space(20.0);
        let changed = self.changed();
        Frame::new()
            .fill(pal().bg_secondary)
            .corner_radius(CornerRadius::same(6))
            .inner_margin(Margin::symmetric(12, 10))
            .show(ui, |ui| {
                let w = ui.available_width();
                ui.allocate_ui_with_layout(vec2(w, 32.0), Layout::right_to_left(Align::Center), |ui| {
                    let (start, end, volumes) = (self.start, self.end, self.saved_volumes());
                    let save_hint = if self.trimmed() {
                        "Replaces this clip with the selection; the original goes to the Recycle Bin"
                    } else {
                        "Saves the volumes; the file stays as it is"
                    };
                    let hint = if changed { save_hint } else { "Nothing changed yet" };
                    if button_enabled(ui, "Save", ButtonKind::Primary, 32.0, changed).on_hover_text(hint).clicked() {
                        *choice = Some(Choice::Save { start, end, volumes: volumes.clone() });
                    }
                    let hint = if changed { "Keeps the original" } else { "Nothing changed yet" };
                    if button_enabled(ui, "Save as new clip", ButtonKind::Secondary, 32.0, changed).on_hover_text(hint).clicked() {
                        *choice = Some(Choice::SaveNew { start, end, volumes });
                    }
                    ui.add_space(4.0);
                    if button(ui, "Cancel", ButtonKind::Secondary).clicked() {
                        *choice = Some(Choice::Cancel);
                    }
                });
            });
    }

    /// A volume slider per track, side by side. Playback follows straight away.
    fn volume_sliders(&mut self, ui: &mut Ui) {
        const GAP: f32 = 24.0;
        let w = (ui.available_width() - GAP) / 2.0;
        let before = self.volumes.clone();
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = 0.0;
            for (track, name) in TRACK_NAMES.iter().enumerate() {
                if track > 0 {
                    ui.add_space(GAP);
                }
                ui.allocate_ui_with_layout(vec2(w, 48.0), Layout::top_down(Align::Min), |ui| {
                    let line = self.volumes.track_mut(track);
                    ui.allocate_ui_with_layout(vec2(w, 18.0), Layout::left_to_right(Align::Center), |ui| {
                        text(ui, *name, 14.0, Weight::Semibold, pal().text_normal);
                        ui.with_layout(Layout::right_to_left(Align::Center), |ui| {
                            if line.keys.is_empty() {
                                text(ui, percent(line.level), 14.0, Weight::Semibold, pal().header_primary);
                            } else if ui.link(egui::RichText::new("Reset").font(font(14.0, Weight::Semibold)).color(LINK)).clicked() {
                                // Back to one volume: the line's at the start.
                                line.level = line.keys[0].gain;
                                line.keys.clear();
                            }
                        });
                    });
                    if line.keys.is_empty() {
                        slider(ui, &mut line.level, 0.0..=Volumes::MAX, 0.05, true);
                    } else {
                        ui.add_space(8.0);
                        let n = line.keys.len();
                        let msg = format!("Set by the volume line ({n} point{})", if n == 1 { "" } else { "s" });
                        text(ui, msg, 13.0, Weight::Regular, pal().text_muted);
                    }
                });
            }
        });
        if self.volumes != before {
            if let Some(p) = &mut self.player {
                p.set_volumes(&self.volumes);
            }
        }
    }

    /// The waveforms with the selection, handles, times and playhead.
    fn waveform(&mut self, ui: &mut Ui) {
        let n = self.tracks.len().max(1);
        let track_h = if n > 1 { TWO_TRACK_HEIGHT } else { ONE_TRACK_HEIGHT };
        let height = track_h * n as f32 + TRACK_GAP * (n - 1) as f32;
        let (panel, _) = ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::hover());
        // The people column (#67) is left of the waveform.
        let gutter = if self.speakers.is_some() { GUTTER } else { 0.0 };
        let panel = panel.with_min_x(panel.left() + gutter);
        let (left, right) = (panel.left() + 14.0, panel.right() - 14.0);
        self.x_range = (left, right);
        let x_at = |f: f32| left + f * (right - left);
        let frac_at = |x: f32| ((x - left) / (right - left)).clamp(0.0, 1.0);
        let min_gap = (MIN_SECONDS / self.seconds).min(1.0);

        // Each track's box, and the area of its bars and volume line.
        let boxes: Vec<(Rect, Rect)> = (0..self.tracks.len())
            .map(|t| {
                let top = panel.top() + t as f32 * (track_h + TRACK_GAP);
                let rect = Rect::from_x_y_ranges(panel.x_range(), top..=top + track_h);
                // Two tracks: room for the name in the corner.
                let (above, below) = if n > 1 { (22.0, 6.0) } else { (12.0, 12.0) };
                (rect, Rect::from_min_max(pos2(left, rect.top() + above), pos2(right, rect.bottom() - below)))
            })
            .collect();
        // The volume lines (#96) first: a press on one isn't a seek.
        let line_hit = self.volume_line_input(ui, &boxes, (left, right));

        // Scrubbing, like on the cards: click or drag on the waveforms to move
        // the playhead (inside the selection). While dragging, the playhead
        // follows the mouse; playback jumps there on release. Registered
        // before the handles so they win where they overlap.
        let (sel_start, sel_end) = (self.start, self.end);
        let in_selection = |f: f32| f.min(sel_end - 0.001).max(sel_start);
        let scrub = ui
            .interact(panel, ui.make_persistent_id("edit-scrub"), Sense::click_and_drag())
            .on_hover_cursor(CursorIcon::PointingHand);
        let line_press = self.line_press;
        let pointer_at = scrub.interact_pointer_pos().filter(|_| !line_press).map(|p| in_selection(frac_at(p.x)));
        let dragging = scrub.dragged() || scrub.is_pointer_button_down_on();
        let drag_at = pointer_at.filter(|_| dragging);
        let released_at = pointer_at.filter(|_| scrub.drag_stopped() || scrub.clicked());

        // Handles: drag to move. They span all tracks.
        let mut hovered_handle = false;
        for handle in [Handle::Start, Handle::End] {
            let f = match handle {
                Handle::Start => self.start,
                Handle::End => self.end,
            };
            let grab = Rect::from_center_size(pos2(x_at(f), panel.center().y), vec2(18.0, panel.height()));
            let id = ui.make_persistent_id(("edit-handle", handle as u8));
            let resp = ui.interact(grab, id, Sense::drag()).on_hover_cursor(CursorIcon::ResizeHorizontal);
            hovered_handle |= resp.hovered() || resp.dragged();
            if let Some(p) = resp.interact_pointer_pos().filter(|_| resp.dragged()) {
                let at = frac_at(p.x);
                match handle {
                    Handle::Start => self.start = at.min(self.end - min_gap).max(0.0),
                    Handle::End => self.end = at.max(self.start + min_gap).min(1.0),
                }
                // The selection changed under the playhead: start over next time.
                self.player = None;
            }
        }

        if !hovered_handle {
            match (self.line_drag, line_hit) {
                (Some(_), _) => ui.ctx().set_cursor_icon(CursorIcon::Grabbing),
                (None, Some(LineHit::Key(..))) => ui.ctx().set_cursor_icon(CursorIcon::Grab),
                (None, Some(LineHit::Line(..))) => ui.ctx().set_cursor_icon(CursorIcon::ResizeVertical),
                (None, None) => {}
            }
        }

        if let Some(at) = released_at {
            self.seek(at);
        }
        // Where it was let go, not the old spot (see #12).
        let head = drag_at.or(released_at).or(self.player.as_ref().map(|p| p.position()));
        self.head = head;
        let painter = ui.painter();
        let seconds = self.seconds;
        let x_of = |s: f32| x_at(s / seconds);
        for ((t, peaks), &(rect, bars)) in self.tracks.iter().enumerate().zip(&boxes) {
            painter.rect_filled(rect, CornerRadius::same(6), pal().bg_tertiary);
            let sel = Rect::from_x_y_ranges(x_at(self.start)..=x_at(self.end), rect.y_range());
            painter.rect_filled(sel, CornerRadius::ZERO, mix(pal().bg_tertiary, BLURPLE, 0.14));
            // Two tracks: name in the corner, bars below it.
            if n > 1 {
                painter.text(rect.left_top() + vec2(10.0, 5.0), egui::Align2::LEFT_TOP, TRACK_NAMES[t], font(12.0, Weight::Bold), pal().header_secondary);
            }
            // Bars are sized by the volume at their time.
            let line = self.volumes.track(t);
            let step = bars.width() / peaks.len() as f32;
            let bar_w = (step * 0.6).max(1.5);
            for (i, p) in peaks.iter().enumerate() {
                let f = (i as f32 + 0.5) / peaks.len() as f32;
                let x = bars.left() + step * (i as f32 + 0.5);
                let h = ((p * line.at(f * seconds)).min(1.0) * bars.height()).max(3.0);
                let inside = f >= self.start && f <= self.end;
                let color = if !inside {
                    pal().gray_btn
                } else if head.is_some_and(|h| f <= h) {
                    pal().header_primary
                } else {
                    pal().text_normal
                };
                painter.rect_filled(Rect::from_center_size(pos2(x, bars.center().y), vec2(bar_w, h)), CornerRadius::same(1), color);
            }

            // The volume line (#96): a faint guide at 100%, then the line
            // through the keyframes, flat before the first and after the last.
            let guide = y_of(bars, 1.0);
            let mut x = bars.left();
            while x < bars.right() {
                let to = (x + 4.0).min(bars.right());
                painter.line_segment([pos2(x, guide), pos2(to, guide)], Stroke::new(1.0, pal().gray_btn));
                x += 8.0;
            }
            let mut points = vec![pos2(bars.left(), y_of(bars, line.at(0.0)))];
            points.extend(line.keys.iter().map(|k| pos2(x_of(k.at), y_of(bars, k.gain))));
            points.push(pos2(bars.right(), y_of(bars, line.at(seconds))));
            painter.add(egui::Shape::line(points, Stroke::new(2.0, LINE_COLOR)));
            for (i, k) in line.keys.iter().enumerate() {
                let active = matches!(line_hit, Some(LineHit::Key(kt, ki)) if kt == t && ki == i);
                let c = pos2(x_of(k.at), y_of(bars, k.gain));
                painter.circle(c, if active { 6.0 } else { 4.5 }, LINE_COLOR, Stroke::new(1.5, pal().bg_tertiary));
            }
        }

        // Handles: blurple bars with a grip.
        for f in [self.start, self.end] {
            let x = x_at(f);
            let bar = Rect::from_center_size(pos2(x, panel.center().y), vec2(6.0, panel.height()));
            painter.rect_filled(bar, CornerRadius::same(3), if hovered_handle { BLURPLE_HOVER } else { BLURPLE });
            for dy in [-6.0, 0.0, 6.0] {
                let c = pos2(x, panel.center().y + dy);
                painter.line_segment([c + vec2(-1.5, 0.0), c + vec2(1.5, 0.0)], Stroke::new(1.5, Color32::WHITE));
            }
        }

        if let Some(h) = head {
            let x = x_at(h);
            painter.line_segment([pos2(x, panel.top() + 4.0), pos2(x, panel.bottom() - 4.0)], Stroke::new(2.0, pal().header_primary));
        }

        // The volume (and time) under the mouse on a volume line.
        if let (Some(hit), Some(p)) = (line_hit, ui.input(|i| i.pointer.hover_pos())) {
            let (at, gain) = match hit {
                LineHit::Key(t, i) => {
                    let k = self.volumes.track(t).keys[i];
                    (k.at, k.gain)
                }
                LineHit::Line(t, at) => (at, self.volumes.track(t).at(at)),
            };
            let label = format!("{} · {}", percent(gain), clock_precise(at));
            let galley = painter.layout_no_wrap(label, font(12.0, Weight::Semibold), pal().header_primary);
            let size = galley.size() + vec2(12.0, 6.0);
            // Above the mouse, kept inside the waveform.
            let min = pos2((p.x - size.x / 2.0).clamp(panel.left(), (panel.right() - size.x).max(panel.left())), p.y - size.y - 12.0);
            let bg = Rect::from_min_size(min, size);
            painter.rect_filled(bg, CornerRadius::same(4), pal().bg_floating);
            painter.galley(bg.min + vec2(6.0, 3.0), galley, pal().header_primary);
        }

        // Times under the handles, kept apart so they don't overlap.
        ui.add_space(6.0);
        let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), 18.0), Sense::hover());
        let row = row.with_min_x(panel.left());
        let font_id = font(13.0, Weight::Semibold);
        let start_label = ui.painter().layout_no_wrap(clock_precise(self.start * self.seconds), font_id.clone(), pal().header_secondary);
        let end_label = ui.painter().layout_no_wrap(clock_precise(self.end * self.seconds), font_id, pal().header_secondary);
        let (sx, ex) = place_labels(
            x_at(self.start),
            x_at(self.end),
            start_label.size().x,
            end_label.size().x,
            row.left(),
            row.right(),
        );
        ui.painter().galley(pos2(sx, row.top()), start_label, pal().header_secondary);
        ui.painter().galley(pos2(ex, row.top()), end_label, pal().header_secondary);
    }

    /// Dragging, adding and removing keyframes on the volume lines (#96),
    /// from the raw mouse input so it can take presses away from seeking.
    /// `boxes` are the tracks' boxes and bar areas. Returns what's under the
    /// mouse (or being dragged).
    fn volume_line_input(&mut self, ui: &Ui, boxes: &[(Rect, Rect)], (left, right): (f32, f32)) -> Option<LineHit> {
        let seconds = self.seconds;
        let x_of = |s: f32| left + s / seconds * (right - left);
        let time_at = |x: f32| ((x - left) / (right - left)).clamp(0.0, 1.0) * seconds;
        let (pointer, pressed, down, right_click, double) = ui.input(|i| {
            let p = &i.pointer;
            (p.hover_pos(), p.primary_pressed(), p.primary_down(), p.secondary_clicked(), p.button_double_clicked(egui::PointerButton::Primary))
        });
        // Only inside this dialog's waveform (not under a menu or popup).
        let pointer = pointer.filter(|_| ui.ui_contains_pointer() || self.line_drag.is_some());

        if let Some(d) = self.line_drag {
            if !down {
                self.line_drag = None;
            } else if let (Some(p), Some(&(_, bars))) = (pointer, boxes.get(d.track)) {
                let line = self.volumes.track_mut(d.track);
                // Between its neighbours, inside the clip.
                let lo = if d.key > 0 { line.keys[d.key - 1].at + 0.01 } else { 0.0 };
                let hi = line.keys.get(d.key + 1).map_or(seconds, |k| k.at - 0.01);
                let k = &mut line.keys[d.key];
                k.at = time_at(p.x).min(hi).max(lo);
                k.gain = gain_at(bars, p.y);
                self.volumes_changed();
                return Some(LineHit::Key(d.track, d.key));
            } else {
                return Some(LineHit::Key(d.track, d.key));
            }
        }

        let p = pointer?;
        // The trim handles win near them.
        let near_handle = [self.start, self.end].iter().any(|f| (p.x - (left + f * (right - left))).abs() < 10.0);
        let hit = if near_handle {
            None
        } else {
            boxes.iter().enumerate().find_map(|(t, &(_, bars))| {
                if !bars.expand2(vec2(6.0, 8.0)).contains(p) {
                    return None;
                }
                let line = self.volumes.track(t);
                let on_key = line.keys.iter().position(|k| pos2(x_of(k.at), y_of(bars, k.gain)).distance(p) < 8.0);
                if let Some(i) = on_key {
                    return Some(LineHit::Key(t, i));
                }
                let at = time_at(p.x);
                ((y_of(bars, line.at(at)) - p.y).abs() < 6.0).then_some(LineHit::Line(t, at))
            })
        };
        if pressed {
            self.line_press = hit.is_some();
        }
        match hit {
            Some(LineHit::Key(t, i)) if right_click || double => {
                let line = self.volumes.track_mut(t);
                let removed = line.keys.remove(i);
                // The last one gone: stay at its volume.
                if line.keys.is_empty() {
                    line.level = removed.gain;
                }
                self.volumes_changed();
                return None;
            }
            Some(LineHit::Key(t, i)) if pressed => self.line_drag = Some(LineDrag { track: t, key: i }),
            Some(LineHit::Line(t, at)) if pressed => {
                let line = self.volumes.track_mut(t);
                if line.keys.len() < crate::volumes::MAX_KEYS {
                    let key = line.keys.partition_point(|k| k.at < at);
                    let gain = line.at(at);
                    line.keys.insert(key, crate::volumes::Key { at, gain });
                    self.line_drag = Some(LineDrag { track: t, key });
                    return Some(LineHit::Key(t, key));
                }
            }
            _ => {}
        }
        hit
    }

    /// The volumes changed in the dialog: playback follows straight away.
    fn volumes_changed(&mut self) {
        if let Some(p) = &mut self.player {
            p.set_volumes(&self.volumes);
        }
    }

    /// The people who talk in the clip (#67): a row each, with their
    /// picture and name in the column left of the waveform, and a dot where
    /// they start and stop talking, joined by a line, on its time axis.
    fn people(&mut self, ui: &mut Ui) {
        let Some(data) = &self.speakers else { return };
        // In order of who talks first (segments are sorted); unnamed last.
        let mut order: Vec<Option<String>> = Vec::new();
        for s in &data.segments {
            if !order.contains(&s.who) {
                order.push(s.who.clone());
            }
        }
        order.sort_by_key(Option::is_none);
        let live = crate::discord_voice::users();
        let own_id = crate::discord_voice::own_id();
        let seconds = data.seconds.max(0.01);
        let (left, right) = self.x_range;
        let x_at = |t: f32| left + (t / seconds).clamp(0.0, 1.0) * (right - left);
        let (sel_start, sel_end) = (self.start, self.end);
        let (avatars, users) = (&mut self.avatars, &self.users);
        let mut seek_to = None;

        ui.add_space(10.0);
        let height = order.len().min(MAX_ROWS) as f32 * PERSON_ROW;
        // A dark panel behind the lines, like the waveform's, with the same
        // tint for the selection; drawn first so the rows go on top.
        const PAD: f32 = 4.0;
        let top = ui.cursor().top();
        let panel = Rect::from_x_y_ranges(left - 14.0..=right + 14.0, top..=top + height + 2.0 * PAD);
        ui.painter().rect_filled(panel, CornerRadius::same(6), pal().bg_tertiary);
        let sel = Rect::from_x_y_ranges(x_at(sel_start * seconds)..=x_at(sel_end * seconds), panel.y_range());
        ui.painter().rect_filled(sel, CornerRadius::ZERO, mix(pal().bg_tertiary, BLURPLE, 0.14));
        ui.add_space(PAD);
        egui::ScrollArea::vertical().id_salt("edit-people").max_height(height).auto_shrink([false, true]).show(ui, |ui| {
            for (r, who) in order.iter().enumerate() {
                let (row, _) = ui.allocate_exact_size(vec2(ui.available_width(), PERSON_ROW), Sense::hover());
                let color = person_color(who.as_deref());
                // Who: you, someone Discord named, or speech without a name.
                let (name, avatar) = match who.as_deref() {
                    Some(YOU) => ("You".to_string(), own_id.clone().map(|id| (id.clone(), live.get(&id).and_then(|u| u.avatar.clone())))),
                    Some(id) => {
                        let (name, hash) = match (live.get(id), users.get(id)) {
                            (Some(u), _) => (u.name.clone(), u.avatar.clone()),
                            (None, Some(u)) => (u.name.clone(), u.avatar.clone()),
                            (None, None) => ("Unknown".to_string(), None),
                        };
                        (name, Some((id.to_string(), hash)))
                    }
                    None => ("Other".to_string(), None),
                };

                // Picture: round, with a ring in the person's colour.
                let center = pos2(row.left() + 12.0, row.center().y);
                let pic = Rect::from_center_size(center, vec2(20.0, 20.0));
                let texture = avatar.as_ref().and_then(|(id, hash)| avatars.get(ui.ctx(), id, hash.as_deref()));
                let painter = ui.painter();
                match texture {
                    Some(t) => {
                        let uv = Rect::from_min_max(pos2(0.0, 0.0), pos2(1.0, 1.0));
                        painter.add(egui::epaint::RectShape::filled(pic, CornerRadius::same(10), Color32::WHITE).with_texture(t.id(), uv));
                    }
                    None => {
                        painter.circle_filled(center, 10.0, color.gamma_multiply(0.8));
                        let initial = if who.is_some() { name.chars().next().unwrap_or('?').to_uppercase().to_string() } else { "?".into() };
                        painter.text(center, egui::Align2::CENTER_CENTER, initial, font(11.0, Weight::Bold), Color32::WHITE);
                    }
                }
                painter.circle_stroke(center, 10.5, Stroke::new(1.5, color));

                // Name, cut with "…" to fit the column.
                let mut job = egui::text::LayoutJob::simple_singleline(name.clone(), font(13.0, Weight::Semibold), pal().text_normal);
                job.wrap = egui::text::TextWrapping {
                    max_width: GUTTER - 44.0,
                    max_rows: 1,
                    break_anywhere: true,
                    overflow_character: Some('…'),
                };
                let galley = painter.layout_job(job);
                painter.galley(pos2(row.left() + 28.0, row.center().y - galley.size().y / 2.0), galley, pal().text_normal);

                // Talking: dots at start and stop, joined by a line.
                for (i, s) in data.segments.iter().filter(|s| &s.who == who).enumerate() {
                    let (xa, xb) = (x_at(s.start), x_at(s.end));
                    let inside = s.end / seconds > sel_start && s.start / seconds < sel_end;
                    let c = if inside { color } else { color.gamma_multiply(0.35) };
                    let y = row.center().y;
                    let hit = Rect::from_x_y_ranges(xa - 5.0..=xb.max(xa) + 5.0, row.y_range());
                    let resp = ui
                        .interact(hit, ui.make_persistent_id(("edit-person", r, i)), Sense::click())
                        .on_hover_cursor(CursorIcon::PointingHand)
                        .on_hover_text(format!("{name} · {} – {}", clock_precise(s.start), clock_precise(s.end)));
                    let painter = ui.painter();
                    let width = if resp.hovered() { 4.0 } else { 3.0 };
                    if xb - xa < 6.0 {
                        painter.circle_filled(pos2((xa + xb) / 2.0, y), 4.0, c);
                    } else {
                        painter.line_segment([pos2(xa, y), pos2(xb, y)], Stroke::new(width, c));
                        painter.circle_filled(pos2(xa, y), 4.0, c);
                        painter.circle_filled(pos2(xb, y), 4.0, c);
                    }
                    if resp.clicked() {
                        seek_to = Some(s.start / seconds);
                    }
                }
            }
        });
        ui.add_space(PAD);
        // The playhead runs on through the rows, where the waveform has it.
        if let Some(h) = self.head {
            let x = x_at(h * seconds);
            ui.painter().line_segment([pos2(x, panel.top() + 4.0), pos2(x, panel.bottom() - 4.0)], Stroke::new(2.0, pal().header_primary));
        }
        // Clicking someone's talking moves the playhead there (inside the selection).
        if let Some(f) = seek_to {
            self.seek(f.min(self.end - 0.001).max(self.start));
        }
    }

    fn toggle_play(&mut self) {
        let result = match &mut self.player {
            Some(p) if !p.is_paused() => {
                p.pause();
                Ok(())
            }
            Some(p) => p.resume(),
            None => match Playback::start(&self.clip.path, self.start, self.volumes.clone()) {
                Ok(p) => {
                    self.player = Some(p);
                    Ok(())
                }
                Err(e) => Err(e),
            },
        };
        if let Err(e) = result {
            self.error = Some(format!("Couldn't play the clip: {e:#}"));
        }
    }

    /// Moves the playhead to `at` (0..=1 of the clip): keeps playing or
    /// paused, or starts playing there if nothing was loaded.
    fn seek(&mut self, at: f32) {
        let result = match &mut self.player {
            Some(p) => p.seek(at),
            None => Playback::start(&self.clip.path, at, self.volumes.clone()).map(|p| self.player = Some(p)),
        };
        if let Err(e) = result {
            self.error = Some(format!("Couldn't play the clip: {e:#}"));
        }
    }

    /// Stops at the end handle, ready to play the selection again.
    fn update_playback(&mut self, ctx: &egui::Context) {
        let Some(p) = &mut self.player else { return };
        if p.position() >= self.end || p.finished() {
            self.player = None;
        } else if !p.is_paused() {
            ctx.request_repaint_after(Duration::from_millis(16));
        }
    }
}

/// Who talked in the clip (#66), if anything was recorded; asks Discord for
/// the current names of the people in it (#67), so renames show.
fn load_speakers(clip: &ClipFile) -> Option<ClipSpeakers> {
    use crate::speakers::{smoothed, MERGE_GAP, MIN_SEGMENT};
    let mut data = crate::speakers::lookup(&crate::speakers::load(), &clip.path).cloned()?;
    // Stretches of talking, not every flicker (#72).
    data.segments = smoothed(&data.segments, MERGE_GAP, MIN_SEGMENT);
    if data.segments.is_empty() {
        return None;
    }
    crate::discord_voice::refresh_users(data.segments.iter().filter_map(|s| s.who.clone()).filter(|w| w != YOU));
    Some(data)
}

/// A person's colour, the same in every clip: from their user id. You are
/// green, speech without a name gray.
pub(super) fn person_color(who: Option<&str>) -> Color32 {
    const COLORS: [Color32; 7] = [
        Color32::from_rgb(0x00, 0xA8, 0xFC), // blue
        Color32::from_rgb(0xEB, 0x45, 0x9E), // fuchsia
        Color32::from_rgb(0xF0, 0xB2, 0x32), // yellow
        Color32::from_rgb(0x9B, 0x84, 0xEE), // purple
        Color32::from_rgb(0xE6, 0x7E, 0x22), // orange
        Color32::from_rgb(0x1A, 0xBC, 0x9C), // teal
        Color32::from_rgb(0xF2, 0x3F, 0x43), // red
    ];
    match who {
        None => pal().text_muted,
        Some(YOU) => Color32::from_rgb(0x23, 0xA5, 0x5A),
        Some(id) => {
            // FNV-1a: stable across runs (unlike the std hasher).
            let h = id.bytes().fold(0xcbf2_9ce4_8422_2325u64, |h, b| (h ^ u64::from(b)).wrapping_mul(0x100_0000_01b3));
            COLORS[(h % COLORS.len() as u64) as usize]
        }
    }
}

/// Left edges for the start and end time labels: centred under their handles
/// where possible, inside `left..right`, and not overlapping (when the
/// handles are close, they push each other apart, inward at the edges).
/// Never panics, whatever the inputs (#6 crash: `clamp` with min > max).
fn place_labels(start_x: f32, end_x: f32, start_w: f32, end_w: f32, left: f32, right: f32) -> (f32, f32) {
    const GAP: f32 = 8.0;
    let within = |x: f32, w: f32| x.min(right - w).max(left);
    let mut sx = within(start_x - start_w / 2.0, start_w);
    let mut ex = within(end_x - end_w / 2.0, end_w);
    if ex < sx + start_w + GAP {
        // Overlap: put the pair side by side around their middle, then
        // shift the pair back inside the row.
        let total = start_w + GAP + end_w;
        let middle = (start_x + end_x) / 2.0;
        sx = (middle - total / 2.0).min(right - total).max(left);
        ex = sx + start_w + GAP;
    }
    (sx, ex)
}

#[cfg(test)]
mod tests {
    use super::place_labels;

    #[test]
    fn labels_never_overlap_or_leave_the_row() {
        let (left, right, w) = (100.0, 700.0, 46.0);
        // Every combination of handle positions, including both at the far
        // right (the crash) and both at the far left.
        for s in 0..=60 {
            for e in s..=60 {
                let sx_handle = left + (right - left) * s as f32 / 60.0;
                let ex_handle = left + (right - left) * e as f32 / 60.0;
                let (sx, ex) = place_labels(sx_handle, ex_handle, w, w, left, right);
                assert!(sx >= left - 0.01, "start label left of the row: {s} {e}");
                assert!(ex + w <= right + 0.01, "end label right of the row: {s} {e}");
                assert!(ex >= sx + w + 7.99, "labels overlap: {s} {e}");
            }
        }
        // Far apart: centred under the handles.
        assert_eq!(place_labels(200.0, 600.0, w, w, left, right), (177.0, 577.0));
        // A row too narrow for both still doesn't panic.
        let _ = place_labels(110.0, 120.0, w, w, 100.0, 140.0);
    }
}
