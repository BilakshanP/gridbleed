//! Live editor for the grid-bleed effect: a carousel preview with a settings panel.
//!
//! Run: cargo run --release --features app --bin app [image ...]
//! With no arguments it loads the images in ./assets.

// Hide the console window on Windows release builds.
#![cfg_attr(all(not(debug_assertions), target_os = "windows"), windows_subsystem = "windows")]

use eframe::egui::{self, Color32, Pos2, Rect, Sense, TextureOptions, Vec2};
use grid_transition::*;
use image::RgbImage;
use std::cmp::Ordering;
use std::path::PathBuf;
use std::sync::mpsc::{sync_channel, Receiver};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Compare file names so that "2.jpg" sorts before "10.jpg".
fn natural_cmp(a: &str, b: &str) -> Ordering {
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return Ordering::Equal,
            (None, _) => return Ordering::Less,
            (_, None) => return Ordering::Greater,
            (Some(x), Some(y)) if x.is_ascii_digit() && y.is_ascii_digit() => {
                let num = |it: &mut std::iter::Peekable<std::str::Chars>| {
                    let mut n = 0u64;
                    while let Some(c) = it.peek().copied().filter(|c| c.is_ascii_digit()) {
                        n = n.saturating_mul(10).saturating_add(c as u64 - '0' as u64);
                        it.next();
                    }
                    n
                };
                match num(&mut a).cmp(&num(&mut b)) {
                    Ordering::Equal => {}
                    o => return o,
                }
            }
            (Some(x), Some(y)) => {
                match x.cmp(&y) {
                    Ordering::Equal => {}
                    o => return o,
                }
                a.next();
                b.next();
            }
        }
    }
}

fn is_media(p: &std::path::Path) -> bool {
    is_media_path(&p.to_string_lossy())
}

fn media_exts() -> Vec<&'static str> {
    IMAGE_EXTS.iter().chain(VIDEO_EXTS.iter()).copied().collect()
}

/// A slide: a still image, or a video decoded on a background thread.
enum Media {
    Still(RgbImage),
    Video { rx: Receiver<RgbImage>, current: RgbImage },
}

impl Media {
    fn open(path: &str, size: [u32; 2], fps: u32) -> Result<Media, String> {
        if !is_video_path(path) {
            return load_image(path, size).map(Media::Still);
        }
        let mut src = Source::open(path, size, fps)?;
        let (tx, rx) = sync_channel::<RgbImage>(2);
        std::thread::spawn(move || {
            // Blocks when the app is not consuming, so decoding never runs ahead.
            while let Ok(f) = src.next_frame() {
                if tx.send(f.clone()).is_err() {
                    break;
                }
            }
        });
        let first = rx
            .recv_timeout(Duration::from_secs(10))
            .map_err(|_| format!("could not decode {path}"))?;
        Ok(Media::Video { rx, current: first })
    }

    fn frame(&self) -> &RgbImage {
        match self {
            Media::Still(i) => i,
            Media::Video { current, .. } => current,
        }
    }

    /// Take the next decoded frame, if there is one (video only).
    fn advance(&mut self) {
        if let Media::Video { rx, current } = self {
            if let Ok(f) = rx.try_recv() {
                *current = f;
            }
        }
    }
}

#[derive(Default)]
struct ExportState {
    progress: f32,
    done: Option<Result<String, String>>,
}

struct App {
    s: Settings,
    paths: Vec<PathBuf>,
    /// Original pixel size of each input.
    natives: Vec<[u32; 2]>,
    /// Output height choice (None = the first input's original size).
    res_height: Option<u32>,
    slides: Vec<Media>,
    outs: Vec<RgbImage>,
    texs: Vec<Option<egui::TextureHandle>>,
    /// What each output texture was last rendered from (skips redundant renders).
    keys: Vec<Option<(Settings, u32, u32)>>,
    version: u32,
    pos: f32,
    target: usize,
    t: f32,
    animate: bool,
    last_tq: f32,
    message: String,
    export_secs: f32,
    export_video: bool,
    exporting: bool,
    export_state: Arc<Mutex<ExportState>>,
    export_msg: Option<Result<String, String>>,
}

impl App {
    fn new(paths: Vec<PathBuf>) -> App {
        let mut app = App {
            s: Settings::default(),
            paths: vec![],
            natives: vec![],
            res_height: None,
            slides: vec![],
            outs: vec![],
            texs: vec![],
            keys: vec![],
            version: 0,
            pos: 0.0,
            target: 0,
            t: 0.0,
            animate: true,
            last_tq: -1.0,
            message: String::new(),
            export_secs: 5.0,
            export_video: false,
            exporting: false,
            export_state: Arc::new(Mutex::new(ExportState::default())),
            export_msg: None,
        };
        app.add_paths(paths);
        app
    }

    fn target_size(&self) -> Option<[u32; 2]> {
        self.natives.first().map(|n| fit_size(*n, self.res_height))
    }

    /// Re-open every input at the current size (slow for many large files).
    fn reload(&mut self) {
        self.slides.clear();
        let mut i = 0;
        while i < self.paths.len() {
            match Media::open(&self.paths[i].to_string_lossy(), self.s.size, self.s.fps) {
                Ok(m) => {
                    self.slides.push(m);
                    i += 1;
                }
                Err(e) => {
                    self.message = e;
                    self.paths.remove(i);
                    self.natives.remove(i);
                }
            }
        }
        // Dropping the first input changes the target size.
        if let Some(t) = self.target_size() {
            if t != self.s.size {
                self.s.size = t;
                return self.reload();
            }
        }
        self.resync();
    }

    fn add_paths(&mut self, paths: Vec<PathBuf>) {
        for p in paths {
            if !is_media(&p) {
                self.message = format!("skipped {} (not an image or video)", p.display());
                continue;
            }
            match source_size(&p.to_string_lossy()) {
                Ok(sz) => {
                    self.paths.push(p);
                    self.natives.push(sz);
                }
                Err(e) => self.message = e,
            }
        }
        let Some(t) = self.target_size() else { return self.resync() };
        if t != self.s.size {
            self.s.size = t;
            return self.reload();
        }
        // Same size: only open the new ones.
        while self.slides.len() < self.paths.len() {
            let i = self.slides.len();
            match Media::open(&self.paths[i].to_string_lossy(), self.s.size, self.s.fps) {
                Ok(m) => self.slides.push(m),
                Err(e) => {
                    self.message = e;
                    self.paths.remove(i);
                    self.natives.remove(i);
                }
            }
        }
        self.resync();
    }

    fn remove(&mut self, i: usize) {
        self.paths.remove(i);
        self.natives.remove(i);
        if self.target_size().is_some_and(|t| t == self.s.size) {
            self.slides.remove(i);
            self.resync();
        } else {
            if let Some(t) = self.target_size() {
                self.s.size = t;
            }
            self.reload();
        }
    }

    fn swap(&mut self, a: usize, b: usize) {
        self.paths.swap(a, b);
        self.natives.swap(a, b);
        if self.target_size().is_some_and(|t| t == self.s.size) {
            self.slides.swap(a, b);
            self.resync();
        } else {
            self.s.size = self.target_size().unwrap_or(self.s.size);
            self.reload();
        }
    }

    fn resync(&mut self) {
        let n = self.slides.len();
        self.outs = (0..n).map(|_| RgbImage::new(1, 1)).collect();
        self.texs = (0..n).map(|_| None).collect();
        self.keys = (0..n).map(|_| None).collect();
        self.version += 1;
        self.target = self.target.min(n.saturating_sub(1));
        self.pos = self.pos.clamp(0.0, n.saturating_sub(1) as f32);
    }

    fn open_folder(&mut self, dir: PathBuf) {
        let Ok(rd) = std::fs::read_dir(&dir) else { return };
        let mut files: Vec<PathBuf> = rd.flatten().map(|e| e.path()).filter(|p| is_media(p)).collect();
        files.sort_by(|a, b| natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()));
        self.paths.clear();
        self.natives.clear();
        self.slides.clear();
        self.add_paths(files);
    }

    fn render_slide(&mut self, ctx: &egui::Context, i: usize, tq: f32) {
        let key = (self.s.clone(), tq.to_bits(), self.version);
        if self.keys[i].as_ref() == Some(&key) {
            return;
        }
        let n = self.slides.len();
        let prev = (i > 0).then(|| self.slides[i - 1].frame());
        let next = (i + 1 < n).then(|| self.slides[i + 1].frame());
        render(&self.s, i, self.slides[i].frame(), prev, next, tq, &mut self.outs[i]);
        let o = &self.outs[i];
        let img = egui::ColorImage::from_rgb([o.width() as usize, o.height() as usize], o.as_raw());
        match &mut self.texs[i] {
            Some(t) => t.set(img, TextureOptions::NEAREST),
            slot => *slot = Some(ctx.load_texture(format!("slide{i}"), img, TextureOptions::NEAREST)),
        }
        self.keys[i] = Some(key);
    }

    fn start_export(&mut self, dir: PathBuf, as_video: bool) {
        let s = self.s.clone();
        let inputs: Vec<String> = self.paths.iter().map(|p| p.to_string_lossy().into_owned()).collect();
        let secs = as_video.then_some(self.export_secs);
        let t0 = self.last_tq.max(0.0);
        let state = self.export_state.clone();
        *state.lock().unwrap() = ExportState::default();
        self.exporting = true;
        self.export_msg = None;
        let dir = dir.to_string_lossy().into_owned();
        std::thread::spawn(move || {
            let r = export(&s, &inputs, &dir, secs, t0, &mut |p| state.lock().unwrap().progress = p);
            state.lock().unwrap().done =
                Some(r.map(|files| format!("Wrote {} files to {dir}", files.len())));
        });
    }

    fn controls(&mut self, ui: &mut egui::Ui) {
        let ctx = ui.ctx().clone();
        egui::ScrollArea::vertical().show(ui, |ui| {
            ui.heading("Images and videos");
            ui.horizontal(|ui| {
                if ui.button("Add images…").clicked() {
                    if let Some(f) = rfd::FileDialog::new().add_filter("images and videos", &media_exts()).pick_files() {
                        self.add_paths(f);
                    }
                }
                if ui.button("Open folder…").clicked() {
                    if let Some(d) = rfd::FileDialog::new().pick_folder() {
                        self.open_folder(d);
                    }
                }
            });
            ui.label("Tip: drop files onto the window.");
            ui.label("Best results: files with the same resolution and aspect ratio. Others are scaled and cropped to match the first file.");
            let mut action: Option<(usize, i32)> = None;
            let tgt = self.s.size;
            for (i, p) in self.paths.iter().enumerate() {
                ui.horizontal(|ui| {
                    ui.label(format!("{}. {}", i + 1, p.file_name().unwrap_or_default().to_string_lossy()));
                    if ui.small_button("↑").clicked() && i > 0 {
                        action = Some((i, -1));
                    }
                    if ui.small_button("↓").clicked() && i + 1 < self.paths.len() {
                        action = Some((i, 1));
                    }
                    if ui.small_button("✕").clicked() {
                        action = Some((i, 0));
                    }
                });
                let n = self.natives[i];
                if n != tgt {
                    let aspect = (n[0] as f32 / n[1] as f32) / (tgt[0] as f32 / tgt[1] as f32);
                    let note = if (aspect - 1.0).abs() > 0.01 {
                        format!("   {}x{}: different aspect ratio, will be cropped", n[0], n[1])
                    } else {
                        format!("   {}x{}: will be scaled to match", n[0], n[1])
                    };
                    ui.colored_label(Color32::from_rgb(230, 180, 60), note);
                }
            }
            match action {
                Some((i, 0)) => self.remove(i),
                Some((i, d)) => self.swap(i, (i as i32 + d) as usize),
                None => {}
            }
            if !self.message.is_empty() {
                ui.colored_label(Color32::LIGHT_RED, &self.message);
            }

            ui.separator();
            ui.heading("Output size");
            let before = self.res_height;
            let label = |h: Option<u32>, nat: Option<[u32; 2]>| match (h, nat) {
                (_, None) => "original".to_string(),
                (h, Some(n)) => {
                    let sz = fit_size(n, h);
                    match h {
                        None => format!("original ({}x{})", sz[0], sz[1]),
                        Some(_) => format!("{}x{}", sz[0], sz[1]),
                    }
                }
            };
            let nat = self.natives.first().copied();
            egui::ComboBox::from_label("resolution")
                .selected_text(label(self.res_height, nat))
                .show_ui(ui, |ui| {
                    for h in [None, Some(2160), Some(1440), Some(1080), Some(720), Some(480)] {
                        ui.selectable_value(&mut self.res_height, h, label(h, nat));
                    }
                });
            if self.res_height != before {
                if let Some(t) = self.target_size() {
                    self.s.size = t;
                    self.reload();
                }
            }
            ui.label("Original keeps full quality. A lower resolution previews and exports faster.");

            ui.separator();
            ui.heading("Presets");
            ui.horizontal_wrapped(|ui| {
                // A preset changes the look only. The media size and frame rate
                // belong to the loaded files, so they must survive.
                let mut s = Settings {
                    size: self.s.size,
                    fps: self.s.fps,
                    seed: self.s.seed,
                    cell: self.s.cell,
                    grid_alpha: self.s.grid_alpha,
                    ..Settings::default()
                };
                if ui.button("Block 50/50").clicked() {
                    self.s = s.clone();
                }
                if ui.button("Corner (one-way)").clicked() {
                    s.bleed_prev = false;
                    s.shape = Shape::Band;
                    s.density = 1.0;
                    s.overlap = 0.25;
                    self.s = s.clone();
                }
                if ui.button("Moon").clicked() {
                    s.shape = Shape::Crescent;
                    s.overlap = 0.45;
                    s.center = [0.55, 0.5];
                    s.radius = 0.42;
                    s.cut_offset = [-0.35, 0.1];
                    s.cut_radius = 0.85;
                    s.softness = 0.1;
                    s.density = 1.0;
                    self.s = s.clone();
                }
                if ui.button("Circle").clicked() {
                    s.shape = Shape::Circle;
                    s.overlap = 0.45;
                    s.center = [0.5, 0.5];
                    s.radius = 0.4;
                    s.softness = 0.15;
                    s.density = 1.0;
                    self.s = s.clone();
                }
            });

            ui.separator();
            ui.heading("Bleed");
            ui.horizontal(|ui| {
                ui.checkbox(&mut self.s.bleed_prev, "from previous (left)");
                ui.checkbox(&mut self.s.bleed_next, "from next (right)");
            });
            let max = self.s.max_overlap();
            self.s.overlap = self.s.overlap.min(max);
            ui.add(egui::Slider::new(&mut self.s.overlap, 0.05..=max).text("overlap"));
            ui.add(egui::Slider::new(&mut self.s.density, 0.0..=1.0).text("density (0.5 = equal mix)"));
            ui.add(egui::Slider::new(&mut self.s.fade, 0.0..=1.0).text("fade (soft block ends)"));

            ui.separator();
            ui.heading("Shape");
            egui::ComboBox::from_label("shape")
                .selected_text(self.s.shape.name())
                .show_ui(ui, |ui| {
                    for sh in Shape::ALL {
                        ui.selectable_value(&mut self.s.shape, sh, sh.name());
                    }
                });
            if self.s.shape != Shape::Block {
                ui.add(egui::Slider::new(&mut self.s.angle_deg, 0.0..=360.0).text("angle").suffix("°"));
                ui.add(egui::Slider::new(&mut self.s.softness, 0.0..=1.0).text("edge softness"));
            }
            match self.s.shape {
                Shape::Block => {
                    ui.label("Same mix everywhere in the seam block.");
                }
                Shape::Band | Shape::Wave => {
                    ui.add(egui::Slider::new(&mut self.s.reach, 0.0..=1.0).text("reach"));
                }
                Shape::Circle | Shape::Crescent => {
                    ui.add(egui::Slider::new(&mut self.s.center[0], -0.5..=1.5).text("centre x"));
                    ui.add(egui::Slider::new(&mut self.s.center[1], -0.5..=1.5).text("centre y"));
                    ui.add(egui::Slider::new(&mut self.s.radius, 0.05..=1.0).text("radius"));
                    ui.label("Circles need a wide overlap (0.35 to 0.45) to fit.");
                }
            }
            if self.s.shape == Shape::Crescent {
                ui.add(egui::Slider::new(&mut self.s.cut_offset[0], -1.5..=1.5).text("cut x"));
                ui.add(egui::Slider::new(&mut self.s.cut_offset[1], -1.5..=1.5).text("cut y"));
                ui.add(egui::Slider::new(&mut self.s.cut_radius, 0.2..=1.5).text("cut radius"));
            }
            if self.s.shape == Shape::Wave {
                ui.add(egui::Slider::new(&mut self.s.wave_freq, 0.5..=12.0).text("wave frequency"));
                ui.add(egui::Slider::new(&mut self.s.wave_amp, 0.0..=0.6).text("wave amplitude"));
            }

            ui.separator();
            ui.heading("Cells");
            ui.add(egui::Slider::new(&mut self.s.cell, 6..=240).step_by(2.0).text("cell size (px)"));
            let (cw, ch, _, _) = self.s.canvas();
            ui.label(format!(
                "Output is {}x{}: trimmed to whole cells (centred).",
                self.s.out_width(),
                ch
            ));
            let _ = cw;
            ui.add(egui::Slider::new(&mut self.s.grid_alpha, 0.0..=1.0).text("grid lines"));

            ui.separator();
            ui.heading("Timing");
            ui.checkbox(&mut self.animate, "animate");
            ui.add(egui::Slider::new(&mut self.s.min_hold, 0.02..=3.0).logarithmic(true).text("min hold (s)"));
            ui.add(egui::Slider::new(&mut self.s.max_hold, 0.02..=3.0).logarithmic(true).text("max hold (s)"));
            if self.s.max_hold < self.s.min_hold {
                self.s.max_hold = self.s.min_hold;
            }
            ui.horizontal(|ui| {
                ui.label("seed");
                ui.add(egui::DragValue::new(&mut self.s.seed));
                if ui.button("randomise").clicked() {
                    self.s.seed = self.s.seed.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
                }
            });

            ui.separator();
            ui.heading("Export");
            match find_ffmpeg() {
                Some(p) => {
                    ui.label(format!("ffmpeg: {}", p.display()));
                }
                None => {
                    ui.colored_label(Color32::LIGHT_RED, FFMPEG_HELP);
                    if ui.button("Locate ffmpeg…").clicked() {
                        if let Some(f) = rfd::FileDialog::new().pick_file() {
                            set_ffmpeg(Some(f));
                        }
                    }
                }
            }
            let fps_before = self.s.fps;
            egui::ComboBox::from_label("frame rate")
                .selected_text(format!("{} fps", self.s.fps))
                .show_ui(ui, |ui| {
                    for f in [24, 25, 30, 50, 60] {
                        ui.selectable_value(&mut self.s.fps, f, format!("{f} fps"));
                    }
                });
            if self.s.fps != fps_before && self.slides.iter().any(|m| matches!(m, Media::Video { .. })) {
                self.reload();
            }
            ui.checkbox(&mut self.export_video, "export MP4 videos (otherwise PNG stills)");
            if self.export_video {
                ui.add(egui::Slider::new(&mut self.export_secs, 1.0..=60.0).text("seconds"));
            }
            let has_video = self.paths.iter().any(|p| is_video_path(&p.to_string_lossy()));
            let as_video = self.export_video || has_video;
            if self.exporting {
                let p = self.export_state.lock().unwrap().progress;
                ui.add(egui::ProgressBar::new(p).show_percentage());
            } else if ui
                .add_enabled(self.slides.len() >= 2, egui::Button::new("Export…"))
                .on_disabled_hover_text("Add at least two images or videos")
                .clicked()
            {
                if as_video && find_ffmpeg().is_none() {
                    self.export_msg = Some(Err(FFMPEG_HELP.to_string()));
                } else if let Some(dir) = rfd::FileDialog::new().pick_folder() {
                    self.start_export(dir, as_video);
                }
            }
            match &self.export_msg {
                Some(Ok(m)) => {
                    ui.label(m);
                }
                Some(Err(e)) => {
                    ui.colored_label(Color32::LIGHT_RED, e);
                }
                None => {}
            }

            ui.separator();
            if ui.button("Copy CLI flags").clicked() {
                ctx.copy_text(self.s.to_cli_flags());
            }
        });
    }

    fn carousel(&mut self, ui: &mut egui::Ui, tq: f32) {
        let n = self.slides.len();
        if n == 0 {
            ui.centered_and_justified(|ui| ui.label("Add or drop images or videos to start."));
            return;
        }
        let avail = ui.available_rect_before_wrap().shrink(16.0);
        let aspect = self.s.out_width() as f32 / self.s.out_height() as f32;
        let h = (avail.height() - 40.0).min(avail.width() / aspect).max(50.0);
        let size = Vec2::new(h * aspect, h);
        let rect = Rect::from_center_size(avail.center() - Vec2::new(0.0, 12.0), size);

        let resp = ui.allocate_rect(rect, Sense::click_and_drag());
        let dt = ui.input(|i| i.stable_dt).min(0.1);
        if resp.dragged() {
            // Follow the mouse, with resistance past the first and last slide.
            let d = -resp.drag_delta().x / rect.width();
            let over = self.pos < 0.0 || self.pos > (n - 1) as f32;
            self.pos += if over { d * 0.4 } else { d };
        } else {
            if resp.drag_stopped() {
                let vx = ui.input(|i| i.pointer.velocity().x);
                let off = self.pos - self.target as f32;
                let mut t = self.target as i32;
                if off > 0.25 || (vx < -500.0 && off > 0.02) {
                    t += 1;
                } else if off < -0.25 || (vx > 500.0 && off < -0.02) {
                    t -= 1;
                }
                self.target = t.clamp(0, n as i32 - 1) as usize;
            }
            self.pos += (self.target as f32 - self.pos) * (1.0 - (-14.0 * dt).exp());
            if (self.target as f32 - self.pos).abs() < 0.0005 {
                self.pos = self.target as f32;
            }
        }
        if resp.hovered() {
            let (left, right) = ui.input(|i| (i.key_pressed(egui::Key::ArrowLeft), i.key_pressed(egui::Key::ArrowRight)));
            if left && self.target > 0 {
                self.target -= 1;
            }
            if right && self.target + 1 < n {
                self.target += 1;
            }
        }

        let ctx = ui.ctx().clone();
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 0.0, Color32::BLACK);
        for i in 0..n {
            let off = i as f32 - self.pos;
            if off.abs() >= 1.0 {
                continue;
            }
            self.render_slide(&ctx, i, tq);
            if let Some(tex) = &self.texs[i] {
                let r = rect.translate(Vec2::new(off * rect.width(), 0.0));
                painter.image(
                    tex.id(),
                    r,
                    Rect::from_min_max(Pos2::ZERO, Pos2::new(1.0, 1.0)),
                    Color32::WHITE,
                );
            }
        }

        // Dots and counter under the picture.
        let cur = self.pos.round().clamp(0.0, (n - 1) as f32) as usize;
        let y = rect.bottom() + 16.0;
        let start = rect.center().x - (n as f32 - 1.0) * 7.0;
        let p = ui.painter();
        for i in 0..n {
            let c = if i == cur { Color32::from_rgb(79, 140, 255) } else { Color32::from_gray(80) };
            p.circle_filled(Pos2::new(start + i as f32 * 14.0, y), 3.5, c);
        }
        p.text(
            Pos2::new(rect.right() - 6.0, rect.top() + 6.0),
            egui::Align2::RIGHT_TOP,
            format!("{}/{}", cur + 1, n),
            egui::FontId::proportional(13.0),
            Color32::WHITE,
        );
    }
}

impl eframe::App for App {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        let dropped: Vec<PathBuf> =
            ctx.input(|i| i.raw.dropped_files.iter().map(|f| f.path().to_path_buf()).collect());
        if !dropped.is_empty() {
            self.add_paths(dropped);
        }

        let dt = ctx.input(|i| i.stable_dt).min(0.1);
        if self.animate {
            self.t += dt;
        }
        // Quantise to 30 steps/s so we do not re-render faster than a video would.
        let fps = self.s.fps as f32;
        let tq = (self.t * fps).floor() / fps;
        if self.animate && tq != self.last_tq {
            self.slides.iter_mut().for_each(Media::advance);
        }
        self.last_tq = tq;
        if self.exporting {
            if let Some(r) = self.export_state.lock().unwrap().done.take() {
                self.exporting = false;
                self.export_msg = Some(r);
            }
        }

        egui::Panel::left("controls").default_size(320.0).show(ui, |ui| self.controls(ui));
        egui::CentralPanel::default().show(ui, |ui| self.carousel(ui, tq));

        let moving = (self.pos - self.target as f32).abs() > 0.0005;
        if self.animate || moving || self.exporting {
            ctx.request_repaint();
        }
    }
}

fn main() -> eframe::Result {
    let args: Vec<PathBuf> = std::env::args().skip(1).map(PathBuf::from).collect();
    let paths = if args.is_empty() {
        let mut v: Vec<PathBuf> = std::fs::read_dir("assets")
            .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| is_media(p)).collect())
            .unwrap_or_default();
        v.sort_by(|a, b| natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()));
        v.truncate(4);
        v
    } else {
        args
    };
    let options = eframe::NativeOptions {
        viewport: egui::ViewportBuilder::default().with_inner_size([1280.0, 820.0]).with_title("Grid bleed"),
        ..Default::default()
    };
    eframe::run_native("Grid bleed", options, Box::new(|_cc| Ok(Box::new(App::new(paths)))))
}
