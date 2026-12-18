//! Original animated Mythein mascot rendered in Unicode Braille (`2x4` sub-pixels
//! per terminal cell) with a pure-Rust damped harmonic spring morph engine.
//!
//! Visual identity: a soft rounded pebble/squircle core encircled by a delicate
//! breathing halo of radiating Mythein rays (echoing `logo.rs`), with two upright
//! soft rounded-diamond spark eyes cut out as negative space. Zero external crates.

use std::f32::consts::{PI, TAU};
use std::time::{SystemTime, UNIX_EPOCH};

use ratatui::style::Style;
use ratatui::text::{Line, Span};

use super::theme::Theme;

pub const CONTOUR_POINTS: usize = 64;
const PHRASE_DELAY_MIN_SECS: f32 = 3.8;
const PHRASE_DELAY_MAX_SECS: f32 = 5.0;

/// Calm phrase shown when a project exists but has no experiences yet.
pub const PROJECT_EMPTY_PHRASE: &str = "Project ready. Waiting for its first experience.";

/// Thirty-six calm, truthful English phrases shown beside the hero mascot when
/// the workspace has no projects or experiences yet.
pub const EMPTY_PHRASES: [&str; 36] = [
    "Awake & aware.",
    "Waiting to learn from your work.",
    "Quietly ready when you are.",
    "Blank canvas, wide awake.",
    "Listening for your first project.",
    "Ready to grow alongside your work.",
    "No projects yet. Plenty of curiosity.",
    "Warm, attentive, and standing by.",
    "Drop in a project whenever you're ready.",
    "Your first island starts here.",
    "Still space, ready to take shape.",
    "Eyes open. Ready to begin.",
    "Open a project or connect your agent.",
    "Waiting for the first spark.",
    "All quiet. Ready to pick things up.",
    "Here and paying attention.",
    "Nothing to optimize yet. Ready when you are.",
    "Curious about what you'll build first.",
    "Standing by for your first experience.",
    "Ready to map out your work.",
    "Calm, awake, and ready to start.",
    "Connect a tool or start a project here.",
    "A fresh mind, waiting for signal.",
    "Waiting on your first problem to explore.",
    "Tuned in and ready to learn.",
    "The canvas is yours. I'm ready.",
    "Ready to observe, learn, and adapt.",
    "Give me a project and I'll get to work.",
    "First experience creates the first territory.",
    "Resting lightly. Ready in a moment.",
    "Patiently waiting for something real.",
    "Ready whenever your workflow starts.",
    "Clear head, open map, ready to go.",
    "Bring a challenge when you're ready.",
    "Here to learn continuously, starting at zero.",
    "Just waiting on the first thread.",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MascotState {
    Error,
    NeedsInput,
    Creating,
    Loading,
    Celebrate,
    Learning,
    Serving,
    Paused,
    AwakeIdle,
    AwakeEmpty,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct MascotSignals {
    pub has_error: bool,
    pub needs_input: bool,
    pub creating: bool,
    pub loading: bool,
    pub celebrating: bool,
    pub learning: bool,
    pub serving: bool,
    pub project_count: usize,
    pub experience_count: usize,
    pub all_paused_or_archived: bool,
}

/// Pure, priority-ordered mapping from real TUI state to a mascot state.
pub fn resolve_mascot_state(signals: MascotSignals) -> MascotState {
    if signals.has_error {
        MascotState::Error
    } else if signals.needs_input {
        MascotState::NeedsInput
    } else if signals.creating {
        MascotState::Creating
    } else if signals.loading {
        MascotState::Loading
    } else if signals.celebrating {
        MascotState::Celebrate
    } else if signals.learning {
        MascotState::Learning
    } else if signals.serving {
        MascotState::Serving
    } else if signals.experience_count > 0 && signals.all_paused_or_archived {
        MascotState::Paused
    } else if signals.project_count > 0 || signals.experience_count > 0 {
        MascotState::AwakeIdle
    } else {
        MascotState::AwakeEmpty
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MascotSize {
    /// `22x11` cells (`44x44` sub-pixels) for the empty/welcome home screen.
    Hero,
    /// `10x5` cells (`20x20` sub-pixels) for the workspace header/status area.
    Compact,
}

impl MascotSize {
    pub const fn dims(self) -> (usize, usize) {
        match self {
            Self::Hero => (22, 11),
            Self::Compact => (10, 5),
        }
    }

    pub const fn width_u16(self) -> u16 {
        self.dims().0 as u16
    }

    pub const fn height_u16(self) -> u16 {
        self.dims().1 as u16
    }
}

#[derive(Debug, Clone, Copy)]
struct Spring {
    value: f32,
    velocity: f32,
}

impl Spring {
    const fn new(value: f32) -> Self {
        Self {
            value,
            velocity: 0.0,
        }
    }

    fn step(&mut self, target: f32, stiffness: f32, damping: f32, dt: f32) {
        let accel = stiffness * (target - self.value) - damping * self.velocity;
        self.velocity += accel * dt;
        self.value += self.velocity * dt;
    }
}

/// Shuffled non-repeating bag of indices into `EMPTY_PHRASES`.
#[derive(Debug, Clone)]
pub struct PhraseBag {
    order: Vec<usize>,
    cursor: usize,
    last: Option<usize>,
    rng: u64,
}

impl PhraseBag {
    pub fn seeded(seed: u64) -> Self {
        let mut bag = Self {
            order: (0..EMPTY_PHRASES.len()).collect(),
            cursor: 0,
            last: None,
            rng: if seed == 0 {
                0x9E37_79B9_7F4A_7C15
            } else {
                seed
            },
        };
        let len = bag.order.len();
        for i in (2..len).rev() {
            let j = 1 + (bag.next_u64() as usize) % i;
            bag.order.swap(i, j);
        }
        bag
    }

    pub fn from_clock() -> Self {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_nanos() as u64)
            .unwrap_or(0x517C_C1B7_2722_0A95);
        Self::seeded(nanos ^ 0xA076_1D64_78BD_642F)
    }

    fn next_u64(&mut self) -> u64 {
        let mut x = self.rng;
        x ^= x << 13;
        x ^= x >> 7;
        x ^= x << 17;
        self.rng = x;
        x
    }

    fn reshuffle(&mut self) {
        let len = self.order.len();
        for i in (1..len).rev() {
            let j = (self.next_u64() as usize) % (i + 1);
            self.order.swap(i, j);
        }
        // Avoid repeating the exact last phrase across a reshuffle boundary.
        if let Some(prev) = self.last {
            if len > 1 && self.order[0] == prev {
                self.order.swap(0, 1);
            }
        }
        self.cursor = 0;
    }

    fn next_delay_secs(&mut self) -> f32 {
        let t = ((self.next_u64() >> 40) as f32) / ((1u64 << 24) as f32);
        PHRASE_DELAY_MIN_SECS + t * (PHRASE_DELAY_MAX_SECS - PHRASE_DELAY_MIN_SECS)
    }

    pub fn next_phrase(&mut self) -> &'static str {
        if self.cursor >= self.order.len() {
            self.reshuffle();
        }
        let idx = self.order[self.cursor];
        self.cursor += 1;
        self.last = Some(idx);
        EMPTY_PHRASES[idx]
    }
}

#[derive(Debug, Clone)]
pub struct Mascot {
    pub state: MascotState,
    radii: [f32; CONTOUR_POINTS],
    vel_r: [f32; CONTOUR_POINTS],
    scale: Spring,
    squash_y: Spring,
    rotation: Spring,
    ray_scale: Spring,
    gaze_x: Spring,
    gaze_y: Spring,
    eye_open: Spring,
    orbit_alpha: Spring,
    time: f32,
    state_time: f32,
    idle_time: f32,
    blink_timer: f32,
    blink_duration: f32,
    drowsy_until: f32,
    phrase_bag: PhraseBag,
    current_phrase: &'static str,
    phrase_timer: f32,
    phrase_interval: f32,
    pub reduced_motion: bool,
}

impl Default for Mascot {
    fn default() -> Self {
        Self::new()
    }
}

impl Mascot {
    pub fn new() -> Self {
        let reduced_motion = std::env::var("REDUCED_MOTION")
            .ok()
            .is_some_and(|v| !v.is_empty() && v != "0");
        let mut mascot = Self::seeded(PhraseBag::from_clock());
        mascot.reduced_motion = reduced_motion;
        mascot
    }

    pub fn seeded(mut bag: PhraseBag) -> Self {
        let initial = target_contour(MascotState::AwakeEmpty, 0.0);
        let first_phrase = bag.next_phrase();
        let phrase_interval = bag.next_delay_secs();
        Self {
            state: MascotState::AwakeEmpty,
            radii: initial,
            vel_r: [0.0; CONTOUR_POINTS],
            scale: Spring::new(1.0),
            squash_y: Spring::new(1.0),
            rotation: Spring::new(0.0),
            ray_scale: Spring::new(1.0),
            gaze_x: Spring::new(0.0),
            gaze_y: Spring::new(0.0),
            eye_open: Spring::new(1.0),
            orbit_alpha: Spring::new(0.0),
            time: 0.0,
            state_time: 0.0,
            idle_time: 0.0,
            blink_timer: 2.8,
            blink_duration: 0.0,
            drowsy_until: 0.0,
            phrase_bag: bag,
            current_phrase: first_phrase,
            phrase_timer: 0.0,
            phrase_interval,
            reduced_motion: false,
        }
    }

    pub fn current_phrase(&self) -> &'static str {
        self.current_phrase
    }

    pub fn note_interaction(&mut self) {
        self.idle_time = 0.0;
        self.drowsy_until = 0.0;
    }

    pub fn set_state(&mut self, next: MascotState) {
        if self.state != next {
            if self.state == MascotState::Learning {
                self.rotation.value = (self.rotation.value + PI).rem_euclid(TAU) - PI;
            }
            self.state = next;
            self.state_time = 0.0;
            // Subtle energetic squash/pop impulse when morphing between shapes.
            if !self.reduced_motion {
                match next {
                    MascotState::Celebrate => {
                        self.scale.velocity += 2.6;
                        self.squash_y.velocity += 1.4;
                    }
                    MascotState::NeedsInput => {
                        self.scale.velocity += 1.8;
                    }
                    MascotState::Error => {
                        self.squash_y.velocity -= 1.2;
                    }
                    _ => {
                        self.squash_y.velocity += 0.9;
                    }
                }
            }
        }
    }

    pub fn tick(&mut self, raw_dt: f32) {
        let dt = raw_dt.clamp(0.0, 0.05);
        self.time += dt;
        self.state_time += dt;

        if matches!(self.state, MascotState::AwakeEmpty | MascotState::AwakeIdle) {
            self.idle_time += dt;
        } else {
            self.idle_time = 0.0;
        }

        if self.state == MascotState::AwakeEmpty {
            let wall_dt = if raw_dt.is_finite() {
                raw_dt.max(0.0)
            } else {
                0.0
            };
            self.phrase_timer += wall_dt;
            if self.phrase_timer >= self.phrase_interval {
                self.phrase_timer = 0.0;
                self.phrase_interval = self.phrase_bag.next_delay_secs();
                self.current_phrase = self.phrase_bag.next_phrase();
            }
        }

        if self.reduced_motion {
            self.radii = target_contour(self.state, 0.0);
            self.vel_r = [0.0; CONTOUR_POINTS];
            self.scale.value = 1.0;
            self.squash_y.value = 1.0;
            self.rotation.value = 0.0;
            self.ray_scale.value = target_ray_scale(self.state);
            self.gaze_x.value = 0.0;
            self.gaze_y.value = 0.0;
            self.eye_open.value = target_eye_open(self.state);
            self.orbit_alpha.value = if matches!(self.state, MascotState::Learning) {
                1.0
            } else {
                0.0
            };
            return;
        }

        // Natural periodic blinking.
        if matches!(
            self.state,
            MascotState::AwakeEmpty
                | MascotState::AwakeIdle
                | MascotState::Serving
                | MascotState::Learning
        ) {
            if self.blink_duration > 0.0 {
                self.blink_duration = (self.blink_duration - dt).max(0.0);
            } else {
                self.blink_timer -= dt;
                if self.blink_timer <= 0.0 {
                    self.blink_duration = 0.14;
                    self.blink_timer = 3.2 + (self.time * 1.7).sin().abs() * 2.4;
                }
            }
            // Occasional brief drowsy blink after prolonged idle.
            if self.idle_time > 18.0
                && self.drowsy_until <= self.time
                && (self.time as u32).is_multiple_of(13)
            {
                self.drowsy_until = self.time + 1.6;
            }
        } else {
            self.blink_duration = 0.0;
        }

        let target_r = target_contour(self.state, self.time);
        let (stiff, damp) = match self.state {
            MascotState::Celebrate => (210.0, 14.0),
            MascotState::NeedsInput | MascotState::Error => (190.0, 18.0),
            _ => (150.0, 17.0),
        };
        for i in 0..CONTOUR_POINTS {
            let accel = stiff * (target_r[i] - self.radii[i]) - damp * self.vel_r[i];
            self.vel_r[i] += accel * dt;
            self.radii[i] = (self.radii[i] + self.vel_r[i] * dt).clamp(0.15, 1.5);
        }

        let breathe = (self.time * 2.1).sin();
        let target_scale = match self.state {
            MascotState::Celebrate => 1.0 + 0.08 * (self.state_time * 7.0).sin().max(0.0),
            MascotState::Learning => 0.96 + 0.04 * (self.time * 3.0).sin(),
            MascotState::Paused => 0.94 + 0.02 * (self.time * 1.2).sin(),
            MascotState::NeedsInput => 1.0 + 0.05 * (self.time * 4.5).sin().abs(),
            _ => 1.0 + 0.03 * breathe,
        };
        let target_squash = match self.state {
            MascotState::Paused => 0.94,
            MascotState::Celebrate => 1.0 + 0.06 * (self.state_time * 7.0).cos(),
            _ => 1.0 + 0.025 * breathe,
        };
        let target_rot = match self.state {
            MascotState::Learning => self.time * 0.75,
            MascotState::Celebrate => (self.state_time * 5.0).sin() * 0.14,
            _ => 0.0,
        };
        let (gx, gy) = match self.state {
            MascotState::AwakeEmpty | MascotState::AwakeIdle => (
                (self.time * 0.55).sin() * 0.18 * ((self.time * 0.23).cos().max(0.0)),
                (self.time * 0.41).cos() * 0.06,
            ),
            MascotState::Serving => ((self.time * 0.35).sin() * 0.08, 0.0),
            MascotState::NeedsInput => (0.06, -0.04),
            MascotState::Learning => ((self.time * 1.1).sin() * 0.10, -0.02),
            _ => (0.0, 0.0),
        };
        let mut eye_t = target_eye_open(self.state);
        if self.blink_duration > 0.0 {
            eye_t = 0.08;
        } else if self.drowsy_until > self.time {
            eye_t = 0.42;
        }
        let orbit_t = match self.state {
            MascotState::Learning => 1.0,
            MascotState::Celebrate => (1.0 - self.state_time * 0.65).max(0.0),
            _ => 0.0,
        };

        self.scale.step(target_scale, 160.0, 16.0, dt);
        self.squash_y.step(target_squash, 150.0, 15.0, dt);
        if self.state == MascotState::Learning {
            self.rotation.value = target_rot;
            self.rotation.velocity = 0.0;
        } else {
            self.rotation.step(target_rot, 120.0, 16.0, dt);
        }
        self.ray_scale
            .step(target_ray_scale(self.state), 130.0, 16.0, dt);
        self.gaze_x.step(gx, 90.0, 14.0, dt);
        self.gaze_y.step(gy, 90.0, 14.0, dt);
        self.eye_open.step(eye_t, 240.0, 18.0, dt);
        self.orbit_alpha.step(orbit_t, 120.0, 16.0, dt);
    }

    #[cfg(test)]
    pub fn radii(&self) -> &[f32; CONTOUR_POINTS] {
        &self.radii
    }

    /// Render the mascot into styled ratatui `Line`s of exact dimensions `size.dims()`.
    pub fn render(&self, size: MascotSize, theme: &Theme) -> Vec<Line<'static>> {
        let (cw, ch) = size.dims();
        let mut canvas = BrailleCanvas::new(cw, ch);
        let pw = (cw * 2) as f32;
        let ph = (ch * 4) as f32;
        let cx = pw * 0.5;
        let cy = ph * 0.5;
        let base_r = pw.min(ph) * 0.30;

        match self.state {
            MascotState::Loading => self.draw_loading(&mut canvas, cx, cy, base_r),
            MascotState::Creating => self.draw_creating(&mut canvas, cx, cy, base_r),
            _ => {
                // On NeedsInput, pulse cleanly into an exclamation glyph part of each cycle
                // on Hero size; otherwise show wide-eyed alert mascot with accent badge.
                let show_bang = self.state == MascotState::NeedsInput
                    && size == MascotSize::Hero
                    && !self.reduced_motion
                    && (self.state_time % 4.6) > 2.9;
                if show_bang {
                    self.draw_exclamation(&mut canvas, cx, cy, base_r);
                } else {
                    self.draw_orbit_arcs(&mut canvas, cx, cy, base_r, false);
                    self.draw_halo_rays(&mut canvas, size, cx, cy, base_r);
                    self.draw_body(&mut canvas, cx, cy, base_r);
                    self.draw_eyes(&mut canvas, size, cx, cy, base_r);
                    self.draw_orbit_arcs(&mut canvas, cx, cy, base_r, true);
                    if matches!(self.state, MascotState::NeedsInput | MascotState::Error) {
                        self.draw_alert_dot(&mut canvas, size, cx, cy, base_r);
                    }
                }
            }
        }

        canvas.into_lines(theme)
    }

    fn draw_halo_rays(
        &self,
        canvas: &mut BrailleCanvas,
        size: MascotSize,
        cx: f32,
        cy: f32,
        r: f32,
    ) {
        let rs = self.ray_scale.value.clamp(0.0, 1.2);
        if rs < 0.08 {
            return;
        }
        let count = match size {
            MascotSize::Hero => 24usize,
            MascotSize::Compact => 12usize,
        };
        let spin = match self.state {
            MascotState::Learning => self.time * 0.35,
            MascotState::Celebrate => self.time * 1.1,
            MascotState::Serving => self.time * 0.08,
            _ => self.time * 0.05,
        };
        let inner = r * self.scale.value * 1.14;
        let max_len = match size {
            MascotSize::Hero => r * 0.36 * rs,
            MascotSize::Compact => r * 0.34 * rs,
        };
        let layer = match self.state {
            MascotState::Error => Layer::Amber,
            MascotState::Celebrate => Layer::Accent,
            MascotState::Serving => Layer::Green,
            _ => Layer::Halo,
        };
        for i in 0..count {
            let angle = (i as f32 / count as f32) * TAU + spin;
            let wave = if self.reduced_motion {
                1.0
            } else {
                0.78 + 0.22 * (self.time * 2.4 + i as f32 * 0.7).sin()
            };
            let len = max_len * wave;
            let (ca, sa) = (angle.cos(), angle.sin());
            let steps = (len.ceil() as i32).max(1);
            for s in 0..=steps {
                let t = s as f32 / steps as f32;
                let dist = inner + t * len;
                canvas.set(
                    (cx + ca * dist).round() as i32,
                    (cy + sa * dist).round() as i32,
                    layer,
                );
            }
        }
    }

    fn draw_body(&self, canvas: &mut BrailleCanvas, cx: f32, cy: f32, base_r: f32) {
        let sc = self.scale.value.clamp(0.4, 1.4);
        let sy = self.squash_y.value.clamp(0.7, 1.35);
        let sx = 1.0 / sy.sqrt();
        let rot = self.rotation.value;
        let (cr, sr) = ((-rot).cos(), (-rot).sin());
        let body_layer = match self.state {
            MascotState::Paused => Layer::Halo,
            _ => Layer::Body,
        };

        let bound = (base_r * sc * 1.45).ceil() as i32;
        for dy in -bound..=bound {
            for dx in -bound..=bound {
                let ux = (dx as f32) / (base_r * sc * sx);
                let uy = (dy as f32) / (base_r * sc * sy);
                let rx = ux * cr - uy * sr;
                let ry = ux * sr + uy * cr;
                let dist = (rx * rx + ry * ry).sqrt();
                let mut ang = ry.atan2(rx);
                if ang < 0.0 {
                    ang += TAU;
                }
                let fidx = (ang / TAU) * CONTOUR_POINTS as f32;
                let i0 = (fidx.floor() as usize) % CONTOUR_POINTS;
                let i1 = (i0 + 1) % CONTOUR_POINTS;
                let frac = fidx - fidx.floor();
                let contour_r = self.radii[i0] * (1.0 - frac) + self.radii[i1] * frac;
                if dist <= contour_r {
                    canvas.set((cx as i32) + dx, (cy as i32) + dy, body_layer);
                }
            }
        }
    }

    fn draw_eyes(
        &self,
        canvas: &mut BrailleCanvas,
        size: MascotSize,
        cx: f32,
        cy: f32,
        base_r: f32,
    ) {
        let sc = self.scale.value.clamp(0.4, 1.4);
        let gx = self.gaze_x.value * base_r * sc;
        let gy = self.gaze_y.value * base_r * sc;
        let sep = base_r * sc * 0.36;
        let ey = cy - base_r * sc * 0.08 + gy;
        let lx = cx - sep + gx;
        let rx = cx + sep + gx;

        match self.state {
            MascotState::Celebrate => {
                // Joyful `^ ^` upward arcs cut out of the body.
                let span = (base_r * 0.22).max(1.8);
                let lift = (base_r * 0.16).max(1.2);
                for ex in [lx, rx] {
                    let steps = 9;
                    for s in 0..=steps {
                        let t = (s as f32 / steps as f32) * 2.0 - 1.0;
                        let px = ex + t * span;
                        let py = ey - (1.0 - t.abs()) * lift;
                        canvas.clear(px.round() as i32, py.round() as i32);
                        if size == MascotSize::Hero {
                            canvas.clear(px.round() as i32, (py + 1.0).round() as i32);
                        }
                    }
                }
            }
            MascotState::Error => {
                // Calm tilted `/ \` strokes.
                let span = (base_r * 0.20).max(1.5);
                for (ex, dir) in [(lx, 1.0f32), (rx, -1.0f32)] {
                    for s in 0..=8 {
                        let t = (s as f32 / 8.0) * 2.0 - 1.0;
                        let px = ex + t * span;
                        let py = ey - t * span * 0.8 * dir;
                        canvas.clear(px.round() as i32, py.round() as i32);
                        if size == MascotSize::Hero {
                            canvas.clear((px + 0.8).round() as i32, py.round() as i32);
                        }
                    }
                }
            }
            _ => {
                // Upright soft rounded-diamond / rounded-square spark eyes (distinctively
                // Mythein, centered horizontally, never tilted-right pill ovals).
                let open = self.eye_open.value.clamp(0.08, 1.35);
                let erx = match size {
                    MascotSize::Hero => (base_r * 0.17).max(1.6),
                    MascotSize::Compact => (base_r * 0.20).max(1.0),
                };
                let ery = (erx * 1.18 * open).max(0.75);
                let bx = erx.ceil() as i32 + 1;
                let by = ery.ceil() as i32 + 1;
                for ex in [lx, rx] {
                    for dy in -by..=by {
                        for dx in -bx..=bx {
                            let nx = (dx as f32).abs() / erx;
                            let ny = (dy as f32).abs() / ery;
                            // Rounded-diamond superellipse (exponent ~1.45 gives soft
                            // sparkling facets while staying unmistakably upright).
                            let d = nx.powf(1.45) + ny.powf(1.45);
                            if d <= 1.0 {
                                canvas.clear(ex.round() as i32 + dx, ey.round() as i32 + dy);
                            }
                        }
                    }
                }
            }
        }
    }

    fn draw_orbit_arcs(
        &self,
        canvas: &mut BrailleCanvas,
        cx: f32,
        cy: f32,
        base_r: f32,
        front: bool,
    ) {
        let alpha = self.orbit_alpha.value;
        if alpha < 0.1 {
            return;
        }
        let rings: &[(f32, f32, f32, f32, Layer)] = &[
            (1.38, 0.42, 0.48, 1.9, Layer::Accent),
            (1.44, 0.36, -0.58, -1.5, Layer::Green),
            (1.32, 0.46, 1.12, 2.3, Layer::Amber),
        ];
        for &(rx_f, ry_f, tilt, speed, layer) in rings {
            let rx = base_r * rx_f * alpha.min(1.0);
            let ry = base_r * ry_f * alpha.min(1.0);
            let (ct, st) = (tilt.cos(), tilt.sin());
            let phase = self.time * speed;
            let samples = 40;
            for i in 0..samples {
                let a = phase + (i as f32 / samples as f32) * TAU * 0.62;
                let lx = a.cos() * rx;
                let ly = a.sin() * ry;
                let is_front = a.sin() >= 0.0;
                if is_front != front {
                    continue;
                }
                let px = cx + lx * ct - ly * st;
                let py = cy + lx * st + ly * ct;
                canvas.set(px.round() as i32, py.round() as i32, layer);
            }
        }
    }

    fn draw_alert_dot(
        &self,
        canvas: &mut BrailleCanvas,
        size: MascotSize,
        cx: f32,
        cy: f32,
        r: f32,
    ) {
        let pulse = if self.reduced_motion {
            1.0
        } else {
            0.85 + 0.25 * (self.time * 5.0).sin().abs()
        };
        let dx = r * 0.88;
        let dy = -r * 0.82;
        let dr = match size {
            MascotSize::Hero => (r * 0.20 * pulse).max(1.8),
            MascotSize::Compact => (r * 0.24 * pulse).max(1.1),
        };
        canvas.fill_circle(cx + dx, cy + dy, dr, Layer::Amber);
    }

    fn draw_loading(&self, canvas: &mut BrailleCanvas, cx: f32, cy: f32, base_r: f32) {
        let spacing = base_r * 0.68;
        for i in 0..3 {
            let offset = (i as f32 - 1.0) * spacing;
            let phase = self.time * 4.2 - i as f32 * 0.9;
            let lift = if self.reduced_motion {
                0.0
            } else {
                phase.sin() * base_r * 0.18
            };
            let pulse = if self.reduced_motion {
                if i == 1 {
                    1.15
                } else {
                    0.85
                }
            } else {
                0.72 + 0.36 * phase.sin().max(0.0)
            };
            let dr = (base_r * 0.24 * pulse).max(1.1);
            let layer = if pulse > 0.95 {
                Layer::Body
            } else {
                Layer::Halo
            };
            canvas.fill_circle(cx + offset, cy - lift, dr, layer);
        }
    }

    fn draw_creating(&self, canvas: &mut BrailleCanvas, cx: f32, cy: f32, base_r: f32) {
        // Tilted sketching nib/pen silhouette gently writing along a baseline.
        let sway = if self.reduced_motion {
            0.0
        } else {
            (self.time * 4.8).sin() * base_r * 0.22
        };
        let bob = if self.reduced_motion {
            0.0
        } else {
            (self.time * 9.6).cos().abs() * base_r * 0.08
        };
        let tip_x = cx - base_r * 0.30 + sway;
        let tip_y = cy + base_r * 0.45 - bob;
        let angle = -PI * 0.32;
        let (ca, sa) = (angle.cos(), angle.sin());
        let len = base_r * 1.45;
        for s in 0..=24 {
            let t = s as f32 / 24.0;
            let px = tip_x + ca * t * len;
            let py = tip_y + sa * t * len;
            let half_w = if t < 0.22 {
                (t / 0.22) * base_r * 0.18
            } else {
                base_r * 0.18
            };
            canvas.fill_circle(px, py, half_w.max(0.9), Layer::Body);
        }
        // Subtle ink trail spark dots behind the nib.
        for i in 1..=3 {
            let dx = tip_x - i as f32 * base_r * 0.22;
            let dy = tip_y + base_r * 0.10;
            canvas.set(dx.round() as i32, dy.round() as i32, Layer::Accent);
        }
    }

    fn draw_exclamation(&self, canvas: &mut BrailleCanvas, cx: f32, cy: f32, base_r: f32) {
        let bounce = (self.time * 6.0).sin().abs() * base_r * 0.08;
        // Stem
        for s in 0..=18 {
            let t = s as f32 / 18.0;
            let py = cy - base_r * 0.85 - bounce + t * base_r * 1.15;
            let rad = base_r * (0.20 - 0.06 * t);
            canvas.fill_circle(cx, py, rad.max(1.0), Layer::Amber);
        }
        // Dot
        canvas.fill_circle(
            cx,
            cy + base_r * 0.68,
            (base_r * 0.18).max(1.1),
            Layer::Amber,
        );
    }
}

fn target_ray_scale(state: MascotState) -> f32 {
    match state {
        MascotState::Loading | MascotState::Creating => 0.0,
        MascotState::Paused => 0.35,
        MascotState::Error => 0.55,
        MascotState::NeedsInput => 0.9,
        MascotState::Celebrate => 1.15,
        MascotState::Learning => 0.85,
        MascotState::Serving | MascotState::AwakeIdle | MascotState::AwakeEmpty => 1.0,
    }
}

fn target_eye_open(state: MascotState) -> f32 {
    match state {
        MascotState::Paused => 0.36,
        MascotState::NeedsInput => 1.24,
        MascotState::Celebrate => 0.9,
        _ => 1.0,
    }
}

fn target_contour(state: MascotState, time: f32) -> [f32; CONTOUR_POINTS] {
    let mut out = [1.0f32; CONTOUR_POINTS];
    for (i, slot) in out.iter_mut().enumerate() {
        let theta = (i as f32 / CONTOUR_POINTS as f32) * TAU;
        *slot = match state {
            MascotState::Serving => polygon_radius(theta, 6.0, 0.24),
            MascotState::Learning => polygon_radius(theta, 3.0, 0.32),
            MascotState::Paused => {
                // Softly settled pebble slightly flatter underneath.
                let base = squircle_radius(theta, 2.35);
                if theta.sin() > 0.0 {
                    base * (1.0 - 0.06 * theta.sin())
                } else {
                    base
                }
            }
            _ => {
                // Organic soft rounded pebble/squircle with subtle warmth.
                let sq = squircle_radius(theta, 2.45);
                let wobble = 1.0 + 0.02 * (theta * 2.0 + time * 1.1).cos();
                sq * wobble
            }
        };
    }
    out
}

fn squircle_radius(theta: f32, p: f32) -> f32 {
    let c = theta.cos().abs().powf(p);
    let s = theta.sin().abs().powf(p);
    (c + s).powf(-1.0 / p)
}

fn polygon_radius(theta: f32, sides: f32, roundness: f32) -> f32 {
    let sector = TAU / sides;
    let half = sector * 0.5;
    let local = ((theta + half) % sector + sector) % sector - half;
    let sharp = half.cos() / local.cos().max(0.25);
    sharp * (1.0 - roundness) + 1.0 * roundness
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Layer {
    Empty = 0,
    Halo = 1,
    Body = 2,
    Accent = 3,
    Green = 4,
    Amber = 5,
}

impl Layer {
    fn style(self, theme: &Theme) -> Style {
        match self {
            Layer::Empty | Layer::Halo => theme.faint(),
            Layer::Body => theme.ink(),
            Layer::Accent => theme.accent(),
            Layer::Green => theme.green(),
            Layer::Amber => theme.amber(),
        }
    }
}

struct BrailleCanvas {
    w: usize,
    h: usize,
    bits: Vec<u8>,
    layers: Vec<Layer>,
}

impl BrailleCanvas {
    fn new(w: usize, h: usize) -> Self {
        Self {
            w,
            h,
            bits: vec![0; w * h],
            layers: vec![Layer::Empty; w * h],
        }
    }

    fn set(&mut self, px: i32, py: i32, layer: Layer) {
        if px < 0 || py < 0 {
            return;
        }
        let (px, py) = (px as usize, py as usize);
        let (cx, cy) = (px / 2, py / 4);
        if cx >= self.w || cy >= self.h {
            return;
        }
        let idx = cy * self.w + cx;
        self.bits[idx] |= braille_bit(px % 2, py % 4);
        if (layer as u8) >= (self.layers[idx] as u8) {
            self.layers[idx] = layer;
        }
    }

    fn clear(&mut self, px: i32, py: i32) {
        if px < 0 || py < 0 {
            return;
        }
        let (px, py) = (px as usize, py as usize);
        let (cx, cy) = (px / 2, py / 4);
        if cx >= self.w || cy >= self.h {
            return;
        }
        let idx = cy * self.w + cx;
        self.bits[idx] &= !braille_bit(px % 2, py % 4);
    }

    fn fill_circle(&mut self, cx: f32, cy: f32, radius: f32, layer: Layer) {
        let r = radius.max(0.5);
        let b = r.ceil() as i32;
        for dy in -b..=b {
            for dx in -b..=b {
                if (dx as f32).hypot(dy as f32) <= r {
                    self.set(cx.round() as i32 + dx, cy.round() as i32 + dy, layer);
                }
            }
        }
    }

    fn into_lines(self, theme: &Theme) -> Vec<Line<'static>> {
        let mut lines = Vec::with_capacity(self.h);
        for cy in 0..self.h {
            let mut spans: Vec<Span<'static>> = Vec::new();
            let mut run_text = String::new();
            let mut run_layer: Option<Layer> = None;
            for cx in 0..self.w {
                let idx = cy * self.w + cx;
                let bits = self.bits[idx];
                let ch = char::from_u32(0x2800 + u32::from(bits)).unwrap_or(' ');
                let layer = if bits == 0 {
                    Layer::Empty
                } else {
                    self.layers[idx]
                };
                if run_layer == Some(layer) {
                    run_text.push(ch);
                } else {
                    if let Some(prev) = run_layer.take() {
                        spans.push(Span::styled(
                            std::mem::take(&mut run_text),
                            prev.style(theme),
                        ));
                    }
                    run_layer = Some(layer);
                    run_text.push(ch);
                }
            }
            if let Some(prev) = run_layer {
                spans.push(Span::styled(run_text, prev.style(theme)));
            }
            lines.push(Line::from(spans));
        }
        lines
    }
}

const fn braille_bit(x: usize, y: usize) -> u8 {
    match (x, y) {
        (0, 0) => 0x01,
        (0, 1) => 0x02,
        (0, 2) => 0x04,
        (0, 3) => 0x40,
        (1, 0) => 0x08,
        (1, 1) => 0x10,
        (1, 2) => 0x20,
        _ => 0x80,
    }
}

/// Minimal rounded speech bubble with a left pointer tail (`◀`) for the empty-state mascot.
pub fn speech_bubble(phrase: &str, max_width: usize, theme: &Theme) -> Vec<Line<'static>> {
    let inner_cap = max_width.saturating_sub(6).clamp(12, 42);
    let wrapped = wrap_words(phrase, inner_cap);
    let inner_w = wrapped
        .iter()
        .map(|s| s.chars().count())
        .max()
        .unwrap_or(0)
        .max(8);
    let border = theme.border();
    let mut lines = Vec::with_capacity(wrapped.len() + 2);
    lines.push(Line::from(vec![
        Span::raw("  "),
        Span::styled(format!("╭{}╮", "─".repeat(inner_w + 2)), border),
    ]));
    for (i, row) in wrapped.iter().enumerate() {
        let pad = inner_w.saturating_sub(row.chars().count());
        let tail = if i == wrapped.len() / 2 { "◀ " } else { "  " };
        lines.push(Line::from(vec![
            Span::styled(tail, border),
            Span::styled("│ ", border),
            Span::styled(row.clone(), theme.ink()),
            Span::raw(" ".repeat(pad)),
            Span::styled(" │", border),
        ]));
    }
    lines.push(Line::from(vec![
        Span::raw("  "),
        Span::styled(format!("╰{}╯", "─".repeat(inner_w + 2)), border),
    ]));
    lines
}

fn wrap_words(text: &str, max_chars: usize) -> Vec<String> {
    let mut lines = Vec::new();
    let mut current = String::new();
    for word in text.split_whitespace() {
        let wlen = word.chars().count();
        let clen = current.chars().count();
        if current.is_empty() {
            current.push_str(word);
        } else if clen + 1 + wlen <= max_chars {
            current.push(' ');
            current.push_str(word);
        } else {
            lines.push(std::mem::take(&mut current));
            current.push_str(word);
        }
    }
    if !current.is_empty() {
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;

    #[test]
    fn resolve_state_respects_priority_order() {
        assert_eq!(
            resolve_mascot_state(MascotSignals::default()),
            MascotState::AwakeEmpty
        );
        assert_eq!(
            resolve_mascot_state(MascotSignals {
                project_count: 1,
                ..Default::default()
            }),
            MascotState::AwakeIdle
        );
        assert_eq!(
            resolve_mascot_state(MascotSignals {
                project_count: 1,
                experience_count: 2,
                all_paused_or_archived: true,
                ..Default::default()
            }),
            MascotState::Paused
        );
        assert_eq!(
            resolve_mascot_state(MascotSignals {
                project_count: 1,
                experience_count: 1,
                serving: true,
                ..Default::default()
            }),
            MascotState::Serving
        );
        assert_eq!(
            resolve_mascot_state(MascotSignals {
                serving: true,
                learning: true,
                ..Default::default()
            }),
            MascotState::Learning
        );
        assert_eq!(
            resolve_mascot_state(MascotSignals {
                learning: true,
                celebrating: true,
                ..Default::default()
            }),
            MascotState::Celebrate
        );
        assert_eq!(
            resolve_mascot_state(MascotSignals {
                celebrating: true,
                loading: true,
                ..Default::default()
            }),
            MascotState::Loading
        );
        assert_eq!(
            resolve_mascot_state(MascotSignals {
                loading: true,
                creating: true,
                ..Default::default()
            }),
            MascotState::Creating
        );
        assert_eq!(
            resolve_mascot_state(MascotSignals {
                creating: true,
                needs_input: true,
                ..Default::default()
            }),
            MascotState::NeedsInput
        );
        assert_eq!(
            resolve_mascot_state(MascotSignals {
                needs_input: true,
                has_error: true,
                ..Default::default()
            }),
            MascotState::Error
        );
    }

    #[test]
    fn phrase_bag_has_36_unique_phrases_and_no_immediate_repeats() {
        assert_eq!(EMPTY_PHRASES.len(), 36);
        let unique: HashSet<&str> = EMPTY_PHRASES.iter().copied().collect();
        assert_eq!(unique.len(), 36);
        for phrase in EMPTY_PHRASES {
            assert!(!phrase.contains('—'), "em dash in phrase: {phrase}");
            assert!(!phrase.contains('–'), "en dash in phrase: {phrase}");
            let lower = phrase.to_ascii_lowercase();
            assert!(!lower.contains("grok"), "reference brand leak: {phrase}");
            assert!(!lower.contains("truffle"), "reference brand leak: {phrase}");
        }

        let mut bag = PhraseBag::seeded(42);
        let mut first_round = HashSet::new();
        let mut prev = None;
        for i in 0..36 {
            let p = bag.next_phrase();
            if i == 0 {
                assert_eq!(p, "Awake & aware.");
            }
            assert_ne!(Some(p), prev);
            first_round.insert(p);
            prev = Some(p);
        }
        assert_eq!(first_round.len(), 36);
        // Crossing into the second shuffled bag must not repeat the last phrase immediately.
        let next = bag.next_phrase();
        assert_ne!(Some(next), prev);
    }

    #[test]
    fn morphs_stay_bounded_and_render_exact_braille_dimensions() {
        let states = [
            MascotState::AwakeEmpty,
            MascotState::Loading,
            MascotState::Creating,
            MascotState::Learning,
            MascotState::NeedsInput,
            MascotState::Celebrate,
            MascotState::Serving,
            MascotState::Paused,
            MascotState::Error,
            MascotState::AwakeIdle,
        ];
        let theme = Theme::truecolor();
        let mut mascot = Mascot::seeded(PhraseBag::seeded(7));
        for state in states {
            mascot.set_state(state);
            // Include a huge dt to verify clamping prevents NaN/divergence.
            mascot.tick(10.0);
            for _ in 0..12 {
                mascot.tick(0.04);
            }
            for &r in mascot.radii() {
                assert!(r.is_finite() && (0.15..=1.5).contains(&r), "{state:?}: {r}");
            }
            for size in [MascotSize::Hero, MascotSize::Compact] {
                let (w, h) = size.dims();
                let lines = mascot.render(size, &theme);
                assert_eq!(lines.len(), h, "{state:?} {size:?}");
                for line in &lines {
                    let text: String = line.spans.iter().map(|s| s.content.as_ref()).collect();
                    assert_eq!(text.chars().count(), w, "{state:?} {size:?}");
                    for ch in text.chars() {
                        assert!(
                            ('\u{2800}'..='\u{28FF}').contains(&ch),
                            "non-braille char {ch:?} in {state:?}"
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn speech_bubble_wraps_cleanly_with_rounded_box_and_tail() {
        let lines = speech_bubble("Waiting to learn from your work.", 30, &Theme::indexed());
        assert!(lines.len() >= 3);
        let rendered: String = lines
            .iter()
            .map(|l| {
                l.spans
                    .iter()
                    .map(|s| s.content.as_ref())
                    .collect::<String>()
            })
            .collect::<Vec<_>>()
            .join("\n");
        assert!(rendered.contains('╭') && rendered.contains('╰'));
        assert!(rendered.contains('◀'));
    }
}
