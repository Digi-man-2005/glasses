//! glasses-compositor: side-by-side output for the glasses (and a preview window).

use glasses_compositor::app::{self, Options};
use glasses_compositor::geometry::{Eye, EyeSize, Layout};
use glasses_compositor::gpu::{GpuContext, Renderer};
use glasses_compositor::optics::Optics;
use glasses_compositor::patterns::{self, Image, Params};
use glasses_proto::EyeOffsets;
use glassesd::pattern::Pattern;
use std::path::PathBuf;
use std::time::Duration;

const HELP: &str = "\
glasses-compositor [OPTIONS]

  --preview               normal window showing both eyes side by side (no glasses needed)
  --display <N|name>      full-screen on this display (default: primary); see --list-displays
  --list-displays         print displays and exit
  --scale <f>             preview window scale (default 0.5)
  --eye <WxH>             per-eye size (default: from the device, else 1920x1080)
  --optics <file>         optical-correction file (default: identity)
  --pattern <name>        start with a test pattern (crosshair vertical colorbars text checker black pacing)
  --port <n>              glassesd API port (default 47810)   --token-file <path>
  --no-daemon             do not connect to glassesd (local keys only)
  --exit-after <secs>     quit after N seconds and print frame stats as JSON
  --target-hz <hz>        refresh rate used to count missed vsyncs (default: the display's)
  --screenshot <out.png>  headless: render one frame (with --pattern, --offsets, --optics, --calibration) and exit
  --offsets lx,ly,rx,ry   offsets for --screenshot
  --calibration           --screenshot of the calibration view
  --sbs-size              (with --screenshot) 2D layout instead of side-by-side: use --twod
  optics-gen-test <out.toml> [strength]   write a TEST warp mesh (not real lens data)

keys:  1-7 pick pattern  P/Tab/arrows cycle  0/Esc off  C calibrate  O optics on/off  Q quit
       calibration: arrows nudge (shift x10)  Tab other eye  V vertical check  Enter save  Esc cancel
";

fn parse_wh(s: &str) -> Option<EyeSize> {
    let (w, h) = s.split_once('x')?;
    Some(EyeSize { w: w.parse().ok()?, h: h.parse().ok()? })
}

fn write_png(path: &PathBuf, img: &Image) -> Result<(), String> {
    let f = std::fs::File::create(path).map_err(|e| format!("{}: {e}", path.display()))?;
    let mut enc = png::Encoder::new(std::io::BufWriter::new(f), img.w, img.h);
    enc.set_color(png::ColorType::Rgba);
    enc.set_depth(png::BitDepth::Eight);
    let mut w = enc.write_header().map_err(|e| e.to_string())?;
    w.write_image_data(&img.rgba).map_err(|e| e.to_string())
}

fn main() {
    tracing_subscriber::fmt().with_env_filter(tracing_subscriber::EnvFilter::try_from_default_env().unwrap_or_else(|_| "info,wgpu_core=warn,wgpu_hal=warn,naga=warn".into())).init();
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.first().map(String::as_str) == Some("optics-gen-test") {
        let Some(out) = args.get(1) else { return eprintln!("usage: glasses-compositor optics-gen-test <out.toml> [strength]") };
        let strength: f32 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(0.25);
        let header = "# TEST DATA ONLY: a deliberately strong warp to check the correction pass. These are NOT lens values.\n";
        let body = Optics::test_warp(strength).to_toml();
        std::fs::write(out, format!("{header}{body}")).expect("write optics file");
        println!("wrote {out}");
        return;
    }
    let mut o = Options { preview: false, display: None, list_displays: false, scale: 0.5, eye: None, optics: None, port: 47810, token_file: None, no_daemon: false, pattern: None, exit_after: None, target_hz: None };
    let (mut shot, mut offsets, mut calib, mut twod) = (None::<PathBuf>, EyeOffsets::ZERO, false, false);
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let mut val = |name: &str| it.next().cloned().unwrap_or_else(|| { eprintln!("{name} needs a value"); std::process::exit(2) });
        match a.as_str() {
            "--preview" => o.preview = true,
            "--display" => o.display = Some(val("--display")),
            "--list-displays" => o.list_displays = true,
            "--scale" => o.scale = val("--scale").parse().unwrap_or(0.5),
            "--eye" => o.eye = parse_wh(&val("--eye")),
            "--optics" => o.optics = Some(val("--optics").into()),
            "--pattern" => {
                let n = val("--pattern");
                o.pattern = Some(Pattern::parse(&n).unwrap_or_else(|| { eprintln!("unknown pattern {n:?}"); std::process::exit(2) }));
            }
            "--port" => o.port = val("--port").parse().unwrap_or(47810),
            "--token-file" => o.token_file = Some(val("--token-file").into()),
            "--no-daemon" => o.no_daemon = true,
            "--exit-after" => o.exit_after = val("--exit-after").parse().ok().map(Duration::from_secs_f64),
            "--target-hz" => o.target_hz = val("--target-hz").parse().ok(),
            "--screenshot" => shot = Some(val("--screenshot").into()),
            "--offsets" => {
                let v: Vec<i16> = val("--offsets").split(',').filter_map(|x| x.trim().parse().ok()).collect();
                if v.len() == 4 { offsets = EyeOffsets { left_x: v[0], left_y: v[1], right_x: v[2], right_y: v[3] }; } else { eprintln!("--offsets needs lx,ly,rx,ry"); std::process::exit(2) }
            }
            "--calibration" => calib = true,
            "--twod" => twod = true,
            "-h" | "--help" => return print!("{HELP}"),
            other => { eprintln!("unknown option {other}\n\n{HELP}"); std::process::exit(2) }
        }
    }
    if let Some(path) = shot {
        let eye = o.eye.unwrap_or(EyeSize { w: 1920, h: 1080 });
        let optics = match &o.optics { Some(p) => Optics::load(p).unwrap_or_else(|e| { eprintln!("{e}"); std::process::exit(2) }), None => Optics::default() };
        let ctx = GpuContext::new_offscreen().unwrap_or_else(|e| { eprintln!("{e}"); std::process::exit(1) });
        eprintln!("GPU: {}", ctx.adapter_summary());
        let layout = if twod { Layout::TwoD } else { Layout::Sbs };
        let mut r = Renderer::new(ctx.device.clone(), ctx.queue.clone(), eye, layout, optics);
        let imgs = if calib {
            let view = glassesd::daemon::CalibView { offsets: offsets.clone(), eye: glassesd::calibration::Eye::Left, vertical_axis: o.pattern == Some(Pattern::Vertical), vertical_ok: offsets.vertical_error().abs() <= 1, vertical_error_px: offsets.vertical_error() };
            patterns::calibration_images(&view, eye.w, eye.h)
        } else {
            let p = o.pattern.unwrap_or(Pattern::Crosshair);
            [patterns::render(p, eye.w, eye.h, Params { eye: Eye::Left, frame: 0 }), patterns::render(p, eye.w, eye.h, Params { eye: Eye::Right, frame: 0 })]
        };
        r.upload_eye(Eye::Left, &imgs[0], None);
        r.upload_eye(Eye::Right, &imgs[1], None);
        r.compose(layout, &offsets, true);
        let img = r.read_frame().unwrap_or_else(|e| { eprintln!("{e}"); std::process::exit(1) });
        write_png(&path, &img).unwrap_or_else(|e| { eprintln!("{e}"); std::process::exit(1) });
        println!("wrote {} ({}x{})", path.display(), img.w, img.h);
        return;
    }
    if let Err(e) = app::run(o) {
        eprintln!("error: {e}");
        std::process::exit(1);
    }
}
