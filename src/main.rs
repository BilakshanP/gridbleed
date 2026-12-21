//! CLI: render N inputs to N outputs with the grid-bleed effect.
//!
//! Usage: grid-transition <outdir> [options] <input1> <input2> [more...]
//! Run with --help for the options.

use grid_transition::*;

const HELP: &str = "\
usage: grid-transition <outdir> [options] <input1> <input2> [more...]
       grid-transition <outdir> [options] --folder <dir>

  --folder DIR        use every image/video in DIR, in natural name order
                      (alias --dir). Same as 'Open folder' in the editor.
                      Extra input files are added after them.
  --secs N            write mp4s of N seconds (default: png stills if all inputs are images)
  --sides S           next | prev | both | none            (default both)
  --overlap F         shared fraction of width per side    (default 0.2)
  --size WxH          output size in px (default: the first input's own size)
  --height N          scale to this height, keeping the first input's aspect ratio
  --fps N             video frame rate                     (default 30)
  --cell N            cell size in px, even number         (default 24)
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
    let mut folder: Option<String> = None;
    let mut size: Option<[u32; 2]> = None;
    let mut height: Option<u32> = None;
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|a| a == "--help" || a == "-h") || args.len() < 2 {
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
                    assert!(s.cell >= 4 && s.cell % 2 == 0, "--cell must be an even number, 4 or more");
                }
                "--folder" | "--dir" => folder = Some(v.to_string()),
                "--size" => {
                    let (w, h) = v.split_once('x').expect("--size: WIDTHxHEIGHT");
                    size = Some([w.parse().expect("bad width"), h.parse().expect("bad height")]);
                }
                "--height" => height = Some(v.parse().expect("--height: integer")),
                "--fps" => s.fps = v.parse().expect("--fps: integer"),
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
    assert!(!positional.is_empty(), "need an output dir");
    let outdir = positional.remove(0);
    if let Some(dir) = folder {
        let mut files: Vec<String> = list_media(std::path::Path::new(&dir))
            .unwrap_or_else(|e| panic!("{e}"))
            .iter()
            .map(|p| p.to_string_lossy().into_owned())
            .collect();
        files.append(&mut positional);
        positional = files;
    }
    assert!(positional.len() >= 2, "need at least 2 inputs (folder has fewer than 2 images or videos?)");
    s.size = match size {
        Some(sz) => sz,
        None => {
            let native = source_size(&positional[0]).unwrap_or_else(|e| panic!("{e}"));
            fit_size(native, height)
        }
    };
    assert!(s.size[0] % 2 == 0 && s.size[1] % 2 == 0, "--size must be even numbers");
    (outdir, s, secs, positional)
}

fn main() {
    let (outdir, s, secs, inputs) = parse();
    let mut last = -1i32;
    let result = export(&s, &inputs, &outdir, secs, 0.0, &mut |p| {
        let pct = (p * 100.0) as i32;
        if pct != last && pct % 10 == 0 {
            eprintln!("{pct}%");
            last = pct;
        }
    });
    match result {
        Ok(files) => files.iter().for_each(|f| println!("wrote {f}")),
        Err(e) => {
            eprintln!("error: {e}");
            std::process::exit(1);
        }
    }
}
