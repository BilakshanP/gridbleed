//! Core of the grid-bleed effect, shared by the CLI and the egui app.
//!
//! Model: slides lie on a strip, and every source cell is shown at most once.
//! Between slide k and slide k+1 the head of k+1 (its first `m` cell columns)
//! is available to the right zone of k, and the tail of k (its last `m` cell
//! columns) is available to the left zone of k+1. Slide k+1 therefore starts
//! `m` columns in, and slide k hides its last `m` columns, so nothing repeats.

use image::{imageops::FilterType, RgbImage};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, Stdio};
use std::sync::Mutex;

/// Default frame rate for video output.
pub const FPS: u32 = 30;
/// Longest side we allow (GPU texture limit for the preview).
pub const MAX_SIDE: u32 = 8192;
pub const VIDEO_EXTS: [&str; 5] = ["mp4", "mov", "webm", "mkv", "m4v"];
pub const IMAGE_EXTS: [&str; 4] = ["jpg", "jpeg", "png", "webp"];

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Shape {
    /// Uniform block: every zone cell has the same mix probability.
    Block,
    /// Straight band whose edge is perpendicular to the angle.
    Band,
    Circle,
    Crescent,
    /// Band with a wavy edge.
    Wave,
}

impl Shape {
    pub const ALL: [Shape; 5] = [Shape::Block, Shape::Band, Shape::Circle, Shape::Crescent, Shape::Wave];
    pub fn name(self) -> &'static str {
        match self {
            Shape::Block => "block",
            Shape::Band => "band",
            Shape::Circle => "circle",
            Shape::Crescent => "crescent",
            Shape::Wave => "wave",
        }
    }
    pub fn from_name(s: &str) -> Option<Shape> {
        Shape::ALL.into_iter().find(|x| x.name() == s)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Settings {
    /// Size every input is brought to (scaled to fill, then centre-cropped), in
    /// pixels. Use `fit_size` to pick it from the first input.
    pub size: [u32; 2],
    /// Frame rate for video playback and export.
    pub fps: u32,
    /// Cell size in pixels (even numbers only).
    pub cell: u32,
    /// Fraction of the slide width shared with each neighbour.
    pub overlap: f32,
    pub bleed_next: bool,
    pub bleed_prev: bool,
    pub shape: Shape,
    /// Direction of increasing bleed: 0 = toward the outer edge, 90 = toward the top.
    pub angle_deg: f32,
    /// Band and wave: fraction of the zone covered (0..1).
    pub reach: f32,
    /// Edge softness (0 = hard edge, 1 = very gradual).
    pub softness: f32,
    /// Overall probability multiplier (0..1).
    pub density: f32,
    /// Tapers the mix toward both ends of the seam block (0 = uniform, 1 = fades to zero).
    pub fade: f32,
    /// Circle and crescent: centre in zone coordinates (0..1 each, y up) and
    /// radius as a fraction of the slide height.
    pub center: [f32; 2],
    pub radius: f32,
    /// Crescent: offset of the cut-out circle (in units of radius) and its radius ratio.
    pub cut_offset: [f32; 2],
    pub cut_radius: f32,
    pub wave_freq: f32,
    pub wave_amp: f32,
    /// Each cell keeps its state for a random time in this range (seconds).
    pub min_hold: f32,
    pub max_hold: f32,
    pub seed: u32,
    pub grid_alpha: f32,
}

impl Default for Settings {
    fn default() -> Self {
        Settings {
            size: [1296, 720],
            fps: FPS,
            cell: 24,
            overlap: 0.2,
            bleed_next: true,
            bleed_prev: true,
            shape: Shape::Block,
            angle_deg: 45.0,
            reach: 0.5,
            softness: 0.5,
            density: 0.5,
            fade: 0.0,
            center: [1.0, 0.5],
            radius: 0.5,
            cut_offset: [-0.35, 0.0],
            cut_radius: 0.85,
            wave_freq: 3.0,
            wave_amp: 0.15,
            min_hold: 0.12,
            max_hold: 0.6,
            seed: 1,
            grid_alpha: 0.55,
        }
    }
}

impl Settings {
    pub fn sides(&self) -> u32 {
        self.bleed_next as u32 + self.bleed_prev as u32
    }

    pub fn max_overlap(&self) -> f32 {
        0.45
    }

    /// The grid canvas: `size` snapped down to whole cells, centre-cropped.
    /// Returns (width, height, x offset, y offset) into the source frame.
    pub fn canvas(&self) -> (u32, u32, u32, u32) {
        let c = self.cell.max(2) & !1;
        let (cw, ch) = (self.size[0] / c * c, self.size[1] / c * c);
        (cw, ch, (self.size[0] - cw) / 2, (self.size[1] - ch) / 2)
    }

    pub fn cols(&self) -> u32 {
        self.canvas().0 / self.cell_px()
    }

    pub fn rows(&self) -> u32 {
        self.canvas().1 / self.cell_px()
    }

    /// Cell size, forced even so video encoders accept the dimensions.
    pub fn cell_px(&self) -> u32 {
        (self.cell.max(2)) & !1
    }

    /// Width of one merge zone, in cell columns.
    pub fn zone_cols(&self) -> u32 {
        let o = self.overlap.min(self.max_overlap());
        ((o * self.cols() as f32).round() as u32).max(1)
    }

    /// Output width in pixels. Equal for every slide.
    pub fn out_width(&self) -> u32 {
        let cw = self.canvas().0;
        // With both sides on, the seam swaps cells in place, so nothing is cropped.
        if self.sides() == 2 { cw } else { cw - self.zone_cols() * self.cell_px() * self.sides() }
    }

    /// Output height in pixels.
    pub fn out_height(&self) -> u32 {
        self.canvas().1
    }

    /// CLI flags that reproduce these settings.
    pub fn to_cli_flags(&self) -> String {
        let sides = match (self.bleed_next, self.bleed_prev) {
            (true, true) => "both",
            (false, true) => "prev",
            (true, false) => "next",
            (false, false) => "none",
        };
        format!(
            "--size {}x{} --fps {} --cell {} --overlap {:.3} --sides {} --shape {} --angle {:.0} --reach {:.2} --soft {:.2} \
             --density {:.2} --fade {:.2} --center {:.2},{:.2} --radius {:.2} --cut-offset {:.2},{:.2} \
             --cut-radius {:.2} --wave {:.1},{:.2} --hold {:.2},{:.2} --seed {} --grid {:.2}",
            self.size[0], self.size[1], self.fps, self.cell, self.overlap, sides, self.shape.name(), self.angle_deg, self.reach,
            self.softness, self.density, self.fade, self.center[0], self.center[1], self.radius,
            self.cut_offset[0], self.cut_offset[1], self.cut_radius, self.wave_freq,
            self.wave_amp, self.min_hold, self.max_hold, self.seed, self.grid_alpha
        )
    }
}

/// Deterministic hash of (x, y, salt) to [0, 1).
fn hash(x: u32, y: u32, salt: u32) -> f32 {
    let mut h = x.wrapping_mul(0x9E37_79B1)
        ^ y.wrapping_mul(0x85EB_CA6B)
        ^ salt.wrapping_mul(0xC2B2_AE35);
    h ^= h >> 15;
    h = h.wrapping_mul(0x2C1B_3C6D);
    h ^= h >> 12;
    h = h.wrapping_mul(0x297A_2D39);
    h ^= h >> 15;
    (h >> 8) as f32 / (1u32 << 24) as f32
}

fn smooth(x: f32) -> f32 {
    let x = x.clamp(0.0, 1.0);
    x * x * (3.0 - 2.0 * x)
}

/// Maps a signed inside-distance to 0..1 with a ramp of width ~`soft`.
fn edge(inside: f32, soft: f32) -> f32 {
    smooth(0.5 + inside / (2.0 * soft.max(0.01)))
}

/// Probability that a zone cell shows the neighbour's cell.
/// `zc` is the cell column inside the zone (0..m), `cy` the row.
/// `mirror` flips the zone horizontally (used for the left zone).
fn bleed_field(s: &Settings, zc: u32, cy: u32, mirror: bool) -> f32 {
    let m = s.zone_cols() as f32;
    let rows = s.rows() as f32;
    let mut u = (zc as f32 + 0.5) / m;
    if mirror {
        u = 1.0 - u;
    }
    let v = 1.0 - (cy as f32 + 0.5) / rows; // 1 at the top
    let th = s.angle_deg.to_radians();
    let g = 0.5 + (u - 0.5) * th.cos() + (v - 0.5) * th.sin();
    let soft = s.softness * 0.5;

    let band = |g: f32| edge(g - (1.0 - s.reach), soft);
    // Positions in cell units so circles stay round.
    let (px, py) = (u * m, v * rows);
    let r = (s.radius * rows).max(0.5);
    let (cx, cy_) = (s.center[0] * m, s.center[1] * rows);
    let circle = |cx: f32, cy: f32, r: f32| {
        let d = ((px - cx).powi(2) + (py - cy).powi(2)).sqrt();
        edge((r - d) / r, soft)
    };

    let mask = match s.shape {
        Shape::Block => 1.0,
        Shape::Band => band(g),
        Shape::Wave => {
            let perp = -(u - 0.5) * th.sin() + (v - 0.5) * th.cos();
            band(g + s.wave_amp * (s.wave_freq * std::f32::consts::TAU * perp).sin())
        }
        Shape::Circle => circle(cx, cy_, r),
        Shape::Crescent => {
            let outer = circle(cx, cy_, r);
            let inner = circle(
                cx + s.cut_offset[0] * r,
                cy_ + s.cut_offset[1] * r,
                s.cut_radius * r,
            );
            outer * (1.0 - inner)
        }
    };
    // Symmetric taper across the block so both outputs of a seam stay complementary.
    let t = (2.0 * ((zc as f32 + 0.5) / m) - 1.0).abs();
    let taper = 1.0 - s.fade * smooth(t);
    (mask * taper * s.density).clamp(0.0, 1.0)
}

/// Cells hold their state for a random time, then re-roll with a hard cut.
fn cell_pops(s: &Settings, cx: u32, cy: u32, seam: u32, t: f32, p: f32) -> bool {
    if p <= 0.0 {
        return false;
    }
    if p >= 1.0 {
        return true;
    }
    let salt = s.seed.wrapping_mul(0x0100_0193).wrapping_add(seam.wrapping_mul(977));
    let lo = s.min_hold.max(0.02);
    let hi = s.max_hold.max(lo);
    let period = lo + (hi - lo) * hash(cx, cy, salt ^ 10);
    let phase = hash(cx, cy, salt ^ 11) * period;
    let epoch = ((t + phase) / period).floor() as i32 as u32;
    hash(cx, cy, salt ^ epoch.wrapping_mul(7).wrapping_add(13)) < p
}

/// Render output `k`. `a` is slide k; `prev` and `next` are its neighbours
/// (None at the ends). All frames must be `s.size`. `out` is resized if needed.
pub fn render(
    s: &Settings,
    k: usize,
    a: &RgbImage,
    prev: Option<&RgbImage>,
    next: Option<&RgbImage>,
    t: f32,
    out: &mut RgbImage,
) {
    let cell = s.cell_px();
    let (cw, ch, ox, oy) = s.canvas();
    let ow = s.out_width();
    if out.width() != ow || out.height() != ch {
        *out = RgbImage::new(ow, ch);
    }
    // Every frame must be exactly `s.size`; otherwise rows would be misread
    // and the picture turns to noise. Show black rather than garbage.
    let size_ok = |f: &RgbImage| f.width() == s.size[0] && f.height() == s.size[1];
    if !size_ok(a) || !prev.map_or(true, size_ok) || !next.map_or(true, size_ok) {
        out.as_mut().fill(0);
        return;
    }
    let m = s.zone_cols();
    let mpx = m * cell;
    let ocols = ow / cell;
    let rows = ch / cell;
    let both = s.bleed_next && s.bleed_prev;
    // One-way bleed (next only): slides after the first lose the head that the
    // previous slide consumed. With both sides nothing is cropped.
    let lc = if k > 0 && s.bleed_next && !both { mpx } else { 0 };

    let stride_src = (s.size[0] * 3) as usize;
    let stride_out = (ow * 3) as usize;
    let row_bytes = (cell * 3) as usize;
    let dst = out.as_mut();

    for cy in 0..rows {
        for cx in 0..ocols {
            let mut buf: &[u8] = a.as_raw();
            let mut sx = lc + cx * cell;
            // Seam with the next slide: this slide's right zone. The seam index
            // is k, and the same (zc, cy, seam) call in the next slide's left
            // zone yields the same flag, so the two outputs swap complementary cells.
            if let (true, Some(n)) = (s.bleed_next, next) {
                if cx + m >= ocols {
                    let zc = cx + m - ocols;
                    let p = bleed_field(s, zc, cy, false);
                    if cell_pops(s, zc, cy, k as u32, t, p) {
                        buf = n.as_raw();
                        sx = zc * cell; // head of the next slide, in order
                    }
                }
            }
            // Seam with the previous slide: this slide's left zone (seam k-1).
            if let (true, Some(pv)) = (s.bleed_prev, prev) {
                if cx < m {
                    let p = bleed_field(s, cx, cy, !both);
                    if cell_pops(s, cx, cy, (k as u32).wrapping_sub(1), t, p) {
                        buf = pv.as_raw();
                        sx = cw - mpx + cx * cell; // tail of the previous slide
                    }
                }
            }
            for r in 0..cell {
                let y = (cy * cell + r) as usize;
                let so = (y + oy as usize) * stride_src + ((sx + ox) * 3) as usize;
                let d = y * stride_out + (cx * cell * 3) as usize;
                dst[d..d + row_bytes].copy_from_slice(&buf[so..so + row_bytes]);
            }
        }
    }

    // Grid lines.
    let f = 1.0 - s.grid_alpha;
    for y in 0..ch as usize {
        let row = &mut dst[y * stride_out..(y + 1) * stride_out];
        if y as u32 % cell == 0 {
            row.iter_mut().for_each(|v| *v = (*v as f32 * f) as u8);
        } else {
            for x in (0..ow as usize).step_by(cell as usize) {
                row[x * 3..x * 3 + 3].iter_mut().for_each(|v| *v = (*v as f32 * f) as u8);
            }
        }
    }
}

static FFMPEG: Mutex<Option<PathBuf>> = Mutex::new(None);

/// Use this ffmpeg instead of searching (None goes back to searching).
pub fn set_ffmpeg(p: Option<PathBuf>) {
    *FFMPEG.lock().unwrap() = p;
}

/// Finds ffmpeg: the path set with `set_ffmpeg`, else PATH, else the usual
/// install folders (apps launched from Finder do not see Homebrew on PATH).
pub fn find_ffmpeg() -> Option<PathBuf> {
    if let Some(p) = FFMPEG.lock().unwrap().clone() {
        return Some(p);
    }
    let exe = if cfg!(windows) { "ffmpeg.exe" } else { "ffmpeg" };
    let mut dirs: Vec<PathBuf> = std::env::var_os("PATH")
        .map(|p| std::env::split_paths(&p).collect())
        .unwrap_or_default();
    for d in ["/opt/homebrew/bin", "/usr/local/bin", "/usr/bin", "/opt/local/bin"] {
        dirs.push(d.into());
    }
    dirs.into_iter().map(|d| d.join(exe)).find(|p| p.is_file())
}

pub const FFMPEG_HELP: &str = "ffmpeg was not found. Install it: macOS `brew install ffmpeg`, \
Windows `winget install Gyan.FFmpeg`, Debian/Ubuntu `sudo apt install ffmpeg`.";

fn ffmpeg_cmd() -> Result<Command, String> {
    find_ffmpeg().map(Command::new).ok_or_else(|| FFMPEG_HELP.to_string())
}

pub fn is_media_path(path: &str) -> bool {
    let ext = Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    VIDEO_EXTS.contains(&ext.as_str()) || IMAGE_EXTS.contains(&ext.as_str())
}

/// Every image or video directly inside `dir`, in natural name order
/// ("2.jpg" before "10.jpg"). This is what "Open folder" loads.
pub fn list_media(dir: &Path) -> Result<Vec<PathBuf>, String> {
    let rd = std::fs::read_dir(dir).map_err(|e| format!("cannot read {}: {e}", dir.display()))?;
    let mut files: Vec<PathBuf> = rd
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.is_file() && is_media_path(&p.to_string_lossy()))
        .collect();
    files.sort_by(|a, b| natural_cmp(&a.to_string_lossy(), &b.to_string_lossy()));
    Ok(files)
}

/// Compare file names so that "2.jpg" sorts before "10.jpg".
pub fn natural_cmp(a: &str, b: &str) -> std::cmp::Ordering {
    let (mut a, mut b) = (a.chars().peekable(), b.chars().peekable());
    loop {
        match (a.peek().copied(), b.peek().copied()) {
            (None, None) => return std::cmp::Ordering::Equal,
            (None, _) => return std::cmp::Ordering::Less,
            (_, None) => return std::cmp::Ordering::Greater,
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
                    std::cmp::Ordering::Equal => {}
                    o => return o,
                }
            }
            (Some(x), Some(y)) => {
                match x.cmp(&y) {
                    std::cmp::Ordering::Equal => {}
                    o => return o,
                }
                a.next();
                b.next();
            }
        }
    }
}

pub fn is_video_path(path: &str) -> bool {
    let ext = Path::new(path).extension().and_then(|e| e.to_str()).unwrap_or("").to_lowercase();
    VIDEO_EXTS.contains(&ext.as_str())
}

/// Load an image at exactly `size`. Images already that size are not resampled.
pub fn load_image(path: &str, size: [u32; 2]) -> Result<RgbImage, String> {
    let img = image::open(path).map_err(|e| format!("cannot open {path}: {e}"))?;
    if img.width() == size[0] && img.height() == size[1] {
        Ok(img.to_rgb8())
    } else {
        Ok(img.resize_to_fill(size[0], size[1], FilterType::Lanczos3).to_rgb8())
    }
}

/// Pixel size of an image or video (after any rotation metadata).
pub fn source_size(path: &str) -> Result<[u32; 2], String> {
    if !is_video_path(path) {
        return image::image_dimensions(path)
            .map(|(w, h)| [w, h])
            .map_err(|e| format!("cannot read {path}: {e}"));
    }
    // Let ffmpeg decode one frame (it applies rotation) and read the PNG size.
    let out = ffmpeg_cmd()?
        .args(["-loglevel", "error", "-i", path, "-frames:v", "1", "-f", "image2pipe", "-vcodec", "png", "-"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .map_err(|e| format!("failed to run ffmpeg: {e}"))?;
    image::load_from_memory(&out.stdout)
        .map(|i| [i.width(), i.height()])
        .map_err(|_| format!("could not read the first frame of {path}"))
}

/// Pick an even output size from an input size. `height` rescales to that
/// height keeping the aspect ratio; None keeps the original size.
/// Sides are capped at `MAX_SIDE`.
pub fn fit_size(native: [u32; 2], height: Option<u32>) -> [u32; 2] {
    let (mut w, mut h) = (native[0] as f64, native[1] as f64);
    if let Some(th) = height {
        w = w * th as f64 / h;
        h = th as f64;
    }
    let cap = MAX_SIDE as f64 / w.max(h);
    if cap < 1.0 {
        w *= cap;
        h *= cap;
    }
    [(w.round() as u32 & !1).max(2), (h.round() as u32 & !1).max(2)]
}

/// A still image, or a looping video decoded through ffmpeg.
pub enum Source {
    Still(RgbImage),
    Video { child: Child, out: ChildStdout, frame: RgbImage },
}

impl Source {
    /// Open `path` at `size`, decoding video at `fps`.
    pub fn open(path: &str, size: [u32; 2], fps: u32) -> Result<Source, String> {
        let [w, h] = size;
        if is_video_path(path) {
            let vf = format!(
                "scale={w}:{h}:force_original_aspect_ratio=increase,crop={w}:{h},fps={fps}"
            );
            let mut child = ffmpeg_cmd()?
                .args(["-loglevel", "error", "-stream_loop", "-1", "-i", path])
                .args(["-vf", &vf, "-f", "rawvideo", "-pix_fmt", "rgb24", "-"])
                .stdout(Stdio::piped())
                .spawn()
                .map_err(|e| format!("failed to start ffmpeg: {e}"))?;
            let out = child.stdout.take().unwrap();
            Ok(Source::Video { child, out, frame: RgbImage::new(w, h) })
        } else {
            load_image(path, size).map(Source::Still)
        }
    }

    pub fn is_video(&self) -> bool {
        matches!(self, Source::Video { .. })
    }

    /// Advance one frame and return it.
    pub fn next_frame(&mut self) -> Result<&RgbImage, String> {
        match self {
            Source::Still(img) => Ok(img),
            Source::Video { out, frame, .. } => {
                out.read_exact(&mut **frame).map_err(|e| format!("video decode failed: {e}"))?;
                Ok(frame)
            }
        }
    }
}

impl Drop for Source {
    fn drop(&mut self) {
        if let Source::Video { child, .. } = self {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn render_step(
    s: &Settings,
    k: usize,
    a: &mut Source,
    prev: &mut Option<Source>,
    next: &mut Option<Source>,
    t: f32,
    frame: &mut RgbImage,
) -> Result<(), String> {
    let fa = a.next_frame()?.clone();
    let fp = match prev { Some(x) => Some(x.next_frame()?.clone()), None => None };
    let fnx = match next { Some(x) => Some(x.next_frame()?.clone()), None => None };
    render(s, k, &fa, fp.as_ref(), fnx.as_ref(), t, frame);
    Ok(())
}

/// Render every output and write it to `outdir` as `out_N.png` (stills) or
/// `out_N.mp4` (when `secs` is set, or any input is a video: default 5 s).
/// Stills are rendered at time `t0`. `progress` receives 0..1.
/// Returns the files written.
pub fn export(
    s: &Settings,
    inputs: &[String],
    outdir: &str,
    secs: Option<f32>,
    t0: f32,
    progress: &mut dyn FnMut(f32),
) -> Result<Vec<String>, String> {
    std::fs::create_dir_all(outdir).map_err(|e| format!("cannot create {outdir}: {e}"))?;
    let n = inputs.len();
    let secs = secs.or(if inputs.iter().any(|p| is_video_path(p)) { Some(5.0) } else { None });
    let frames = secs.map(|x| ((x * s.fps as f32) as u32).max(1)).unwrap_or(1);
    let mut wrote = Vec::new();

    for k in 0..n {
        let mut a = Source::open(&inputs[k], s.size, s.fps)?;
        let mut prev = if s.bleed_prev && k > 0 { Some(Source::open(&inputs[k - 1], s.size, s.fps)?) } else { None };
        let mut next = if s.bleed_next && k + 1 < n { Some(Source::open(&inputs[k + 1], s.size, s.fps)?) } else { None };
        let mut frame = RgbImage::new(s.out_width(), s.out_height());

        match secs {
            None => {
                render_step(s, k, &mut a, &mut prev, &mut next, t0, &mut frame)?;
                let path = format!("{outdir}/out_{}.png", k + 1);
                frame.save(&path).map_err(|e| format!("cannot save {path}: {e}"))?;
                wrote.push(path);
                progress((k + 1) as f32 / n as f32);
            }
            Some(_) => {
                let path = format!("{outdir}/out_{}.mp4", k + 1);
                let mut enc = ffmpeg_cmd()?
                    .args(["-y", "-loglevel", "error", "-f", "rawvideo", "-pix_fmt", "rgb24"])
                    .args(["-s", &format!("{}x{}", s.out_width(), s.out_height())])
                    .args(["-r", &s.fps.to_string(), "-i", "-"])
                    .args(["-c:v", "libx264", "-pix_fmt", "yuv420p", "-crf", "18", &path])
                    .stdin(Stdio::piped())
                    .spawn()
                    .map_err(|e| format!("failed to start ffmpeg: {e}"))?;
                let mut stdin = enc.stdin.take().unwrap();
                for f in 0..frames {
                    render_step(s, k, &mut a, &mut prev, &mut next, f as f32 / s.fps as f32, &mut frame)?;
                    stdin.write_all(&frame).map_err(|e| format!("ffmpeg stopped: {e}"))?;
                    progress((k as f32 + (f + 1) as f32 / frames as f32) / n as f32);
                }
                drop(stdin);
                if !enc.wait().map_err(|e| e.to_string())?.success() {
                    return Err("ffmpeg encode failed".into());
                }
                wrote.push(path);
            }
        }
    }
    Ok(wrote)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn natural_order() {
        let mut v = vec!["10.jpg", "2.jpg", "1.jpg", "a10.png", "a9.png"];
        v.sort_by(|a, b| natural_cmp(a, b));
        assert_eq!(v, ["1.jpg", "2.jpg", "10.jpg", "a9.png", "a10.png"]);
    }

    #[test]
    fn list_media_filters_and_sorts() {
        let dir = std::env::temp_dir().join(format!("gridbleed_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        for n in ["10.png", "2.jpg", "notes.txt", "clip.mp4"] {
            std::fs::write(dir.join(n), b"").unwrap();
        }
        let names: Vec<String> = list_media(&dir)
            .unwrap()
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        std::fs::remove_dir_all(&dir).ok();
        assert_eq!(names, ["2.jpg", "10.png", "clip.mp4"]);
    }

    fn solid(w: u32, h: u32, v: u8) -> RgbImage {
        RgbImage::from_pixel(w, h, image::Rgb([v, v, v]))
    }

    #[test]
    fn mismatched_frames_give_black_not_noise() {
        let s = Settings { size: [1296, 720], ..Settings::default() };
        let (a, b) = (solid(1920, 1080, 200), solid(1920, 1080, 100));
        let mut out = RgbImage::new(1, 1);
        render(&s, 0, &a, None, Some(&b), 0.0, &mut out);
        assert!(out.as_raw().iter().all(|&v| v == 0));
    }

    #[test]
    fn matching_frames_render_content() {
        let s = Settings { size: [1920, 1080], ..Settings::default() };
        let (a, b) = (solid(1920, 1080, 200), solid(1920, 1080, 100));
        let mut out = RgbImage::new(1, 1);
        render(&s, 0, &a, None, Some(&b), 0.0, &mut out);
        // Only own cells, neighbour cells and darkened grid lines can appear.
        let ok = |v: u8| v == 200 || v == 100 || v == 90 || v == 45;
        assert!(out.as_raw().iter().all(|&v| ok(v)));
        assert_eq!((out.width(), out.height()), (s.out_width(), s.out_height()));
    }

    /// Each source pixel encodes (slide, x, y) in its colour so we can tell
    /// exactly which source cell ended up where.
    fn coded(j: u32, w: u32, h: u32) -> RgbImage {
        RgbImage::from_fn(w, h, |x, y| {
            let v = (j << 18) | (y << 9) | x;
            image::Rgb([(v >> 16) as u8, (v >> 8) as u8, v as u8])
        })
    }

    fn decode(p: &image::Rgb<u8>) -> (u32, u32, u32) {
        let v = ((p[0] as u32) << 16) | ((p[1] as u32) << 8) | p[2] as u32;
        (v >> 18, v & 0x1ff, (v >> 9) & 0x1ff)
    }

    /// Every source cell must be shown at most once across all outputs.
    fn assert_no_repeats(s: &Settings, n: usize, t: f32) {
        let slides: Vec<RgbImage> = (0..n as u32).map(|j| coded(j, s.size[0], s.size[1])).collect();
        let cell = s.cell_px();
        let mut seen = std::collections::HashMap::new();
        for k in 0..n {
            let prev = (k > 0).then(|| &slides[k - 1]);
            let next = (k + 1 < n).then(|| &slides[k + 1]);
            let mut out = RgbImage::new(1, 1);
            render(s, k, &slides[k], prev, next, t, &mut out);
            for cy in 0..out.height() / cell {
                for cx in 0..out.width() / cell {
                    // Centre pixel of the cell, away from the grid lines.
                    let (j, x, y) = decode(out.get_pixel(cx * cell + cell / 2, cy * cell + cell / 2));
                    if let Some(prev_at) = seen.insert((j, x, y), (k, cx, cy)) {
                        panic!(
                            "source cell (slide {j}, x {x}, y {y}) shown twice: output {} cell ({},{}) and output {k} cell ({cx},{cy}) \
                             [sides next={} prev={}, cell {cell}, overlap {}, t {t}]",
                            prev_at.0, prev_at.1, prev_at.2, s.bleed_next, s.bleed_prev, s.overlap
                        );
                    }
                }
            }
        }
    }

    #[test]
    fn no_source_cell_is_shown_twice() {
        for (next, prev) in [(true, true), (true, false), (false, true)] {
            for cell in [20u32, 24, 36] {
                for overlap in [0.1f32, 0.2, 0.4] {
                    for t in [0.0f32, 0.7, 2.3] {
                        let s = Settings {
                            size: [480, 264],
                            cell,
                            overlap,
                            bleed_next: next,
                            bleed_prev: prev,
                            density: 0.5,
                            ..Settings::default()
                        };
                        assert_no_repeats(&s, 3, t);
                    }
                }
            }
        }
    }

    /// The 10x10 example from the design notes: a 5% overlap is one column.
    /// A's last column and B's first column swap complementary cells per row.
    #[test]
    fn spec_example_10x10() {
        let s = Settings {
            size: [240, 240],
            cell: 24,
            overlap: 0.05,
            bleed_next: true,
            bleed_prev: true,
            density: 0.5,
            ..Settings::default()
        };
        assert_eq!((s.cols(), s.rows(), s.zone_cols()), (10, 10, 1));
        let (a, b) = (coded(0, 240, 240), coded(1, 240, 240));
        let (mut oa, mut ob) = (RgbImage::new(1, 1), RgbImage::new(1, 1));
        render(&s, 0, &a, None, Some(&b), 0.0, &mut oa);
        render(&s, 1, &b, Some(&a), None, 0.0, &mut ob);
        let label = |img: &RgbImage, c: u32, r: u32| {
            let (j, x, y) = decode(img.get_pixel(c * 24 + 12, r * 24 + 12));
            format!("{}.{}.{}", if j == 0 { 'a' } else { 'b' }, y / 24, x / 24)
        };
        let mut swapped = 0;
        for r in 0..10 {
            let (a9, b0) = (label(&oa, 9, r), label(&ob, 0, r));
            let sw = a9 == format!("b.{r}.0");
            // Complementary: A takes b.r.0 exactly when B takes a.r.9.
            assert_eq!(sw, b0 == format!("a.{r}.9"), "row {r}: {a9} / {b0}");
            if !sw {
                assert_eq!((a9.as_str(), b0.as_str()), (format!("a.{r}.9").as_str(), format!("b.{r}.0").as_str()));
            }
            swapped += sw as u32;
            // Everything outside that column is untouched.
            for c in 0..9 {
                assert_eq!(label(&oa, c, r), format!("a.{r}.{c}"));
                assert_eq!(label(&ob, c + 1, r), format!("b.{r}.{}", c + 1));
            }
            println!("row {r}: A last = {a9}   B first = {b0}");
        }
        println!("{swapped} of 10 rows swapped");
    }
}
