//! CLI: render N inputs to N outputs with the grid-bleed effect.
//!
//! Usage: grid-transition <outdir> [options] <input1> <input2> [more...]
//! Run with --help for the options.

use grid_transition::*;
use image::RgbImage;
use std::fs;
use std::io::Write;
use std::process::{Child, Command, Stdio};

const HELP: &str = "\
usage: grid-transition <outdir> [options] <input1> <input2> [more...]

  --secs N            write mp4s of N seconds (default: png stills if all inputs are images)
  --sides S           next | prev | both | none            (default both)
  --overlap F         shared fraction of width per side    (default 0.2)
  --cell N            cell size in px: 8 12 16 24 36 48 72 (default 24)
  --shape NAME        block | band | circle | crescent | wave (default block)
  --angle DEG         direction of increasing bleed        (default 45)
  --reach F           band/wave coverage 0..1              (default 0.5)
  --soft F            edge softness 0..1                   (default 0.5)
  --density F         probability multiplier 0..1          (default 0.5)
  --fade F            taper mix toward block ends 0..1     (default 0)
  --center X,Y        circle/crescent centre, 0..1         (default 1,0.5)
  --radius F          circle/crescent radius / height      (default 0.5)
  --cut-offset X,Y    crescent cut-out offset, in radii    (default -0.35,0)
  --cut-radius F      crescent cut-out radius ratio        (default 0.85)
  --wave FREQ,AMP     wave shape                           (default 3,0.15)
  --hold MIN,MAX      seconds a cell keeps its state       (default 0.12,0.6)
  --seed N            random seed                          (default 1)
  --grid F            grid line opacity 0..1               (default 0.55)
";

fn pair(v: &str) -> [f32; 2] {
    let mut it = v.split(',').map(|x| x.trim().parse::<f32>().expect("bad number"));
    [it.next().expect("need A,B"), it.next().expect("need A,B")]
}

fn parse() -> (String, Settings, Option<f32>, Vec<String>) {
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") || args.len() < 3 {
        eprint!("{HELP}");
        std::process::exit(2);
    }
    let mut s = Settings::default();
    let mut secs = None;
    let mut positional = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].as_str();
        if a.starts_with("--") {
            let v = args.get(i + 1).unwrap_or_else(|| panic!("{a} needs a value")).as_str();
            let f = || v.parse::<f32>().unwrap_or_else(|_| panic!("{a}: bad number {v}"));
            match a {
                "--secs" => secs = Some(f()),
                "--sides" => {
                    (s.bleed_next, s.bleed_prev) = match v {
                        "next" => (true, false),
                        "prev" => (false, true),
                        "both" => (true, true),
                        "none" => (false, false),
                        _ => panic!("--sides: next | prev | both | none"),
                    }
                }
                "--overlap" => s.overlap = f(),
                "--cell" => {
                    s.cell = v.parse().expect("--cell: integer");
                    assert!(CELL_CHOICES.contains(&s.cell), "--cell must be one of {CELL_CHOICES:?}");
                }
                "--shape" => s.shape = Shape::from_name(v).expect("--shape: block | band | circle | crescent | wave"),
                "--angle" => s.angle_deg = f(),
                "--reach" => s.reach = f(),
                "--soft" => s.softness = f(),
                "--density" => s.density = f(),
                "--fade" => s.fade = f(),
                "--center" => s.center = pair(v),
                "--radius" => s.radius = f(),
                "--cut-offset" => s.cut_offset = pair(v),
                "--cut-radius" => s.cut_radius = f(),
                "--wave" => [s.wave_freq, s.wave_amp] = pair(v),
                "--hold" => [s.min_hold, s.max_hold] = pair(v),
                "--seed" => s.seed = v.parse().expect("--seed: integer"),
                "--grid" => s.grid_alpha = f(),
                _ => panic!("unknown option {a}"),
            }
            i += 2;
        } else {
            positional.push(args[i].clone());
            i += 1;
        }
    }
    assert!(positional.len() >= 3, "need an output dir and at least 2 inputs");
    let outdir = positional.remove(0);
    (outdir, s, secs, positional)
}

fn spawn_encoder(path: &str, w: u32) -> Child {
    Command::new("ffmpeg")
        .args(["-y", "-loglevel", "error", "-f", "rawvideo", "-pix_fmt", "rgb24"])
        .args(["-s", &format!("{w}x{H}"), "-r", &FPS.to_string(), "-i", "-"])
        .args(["-c:v", "libx264", "-pix_fmt", "yuv420p", "-crf", "18", path])
        .stdin(Stdio::piped())
        .spawn()
        .expect("failed to start ffmpeg")
}

fn main() {
    let (outdir, s, secs, inputs) = parse();
    fs::create_dir_all(&outdir).expect("cannot create output dir");
    let secs = secs.or(if inputs.iter().any(|p| is_video_path(p)) { Some(5.0) } else { None });
    let n = inputs.len();
    let open = |i: usize| Source::open(&inputs[i]).unwrap_or_else(|e| panic!("{e}"));

    for k in 0..n {
        let mut a = open(k);
        let mut prev = (s.bleed_prev && k > 0).then(|| open(k - 1));
        let mut next = (s.bleed_next && k + 1 < n).then(|| open(k + 1));
        let mut frame = RgbImage::new(s.out_width(), H);

        let mut one = |t: f32, frame: &mut RgbImage| {
            let fa = a.next_frame().clone();
            let fp = prev.as_mut().map(|x| x.next_frame().clone());
            let fnx = next.as_mut().map(|x| x.next_frame().clone());
            render(&s, k, &fa, fp.as_ref(), fnx.as_ref(), t, frame);
        };

        match secs {
            None => {
                one(0.0, &mut frame);
                let path = format!("{outdir}/out_{}.png", k + 1);
                frame.save(&path).expect("cannot save png");
                println!("wrote {path}");
            }
            Some(secs) => {
                let path = format!("{outdir}/out_{}.mp4", k + 1);
                let mut enc = spawn_encoder(&path, s.out_width());
                let mut stdin = enc.stdin.take().unwrap();
                for f in 0..(secs * FPS as f32) as u32 {
                    one(f as f32 / FPS as f32, &mut frame);
                    stdin.write_all(&frame).unwrap();
                }
                drop(stdin);
                assert!(enc.wait().unwrap().success(), "ffmpeg encode failed");
                println!("wrote {path}");
            }
        }
    }
}
