//! glasses-compositor: side-by-side output for the glasses (and a preview window).

use glasses_compositor::app::{self, Options};
use glasses_compositor::geometry::{Eye, EyeSize, Layout};
use glasses_compositor::gpu::{GpuContext, Renderer};
use glasses_compositor::optics::Optics;
use glasses_compositor::patterns::{self, Image, Params};
use glasses_proto::EyeOffsets;
use glassesd::pattern::Pattern;
use glassesd::worklayout::{Preset, SourceSpec};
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
  --twod                  (with --screenshot) 2D layout instead of side-by-side
  --fake-capture          synthetic displays/windows instead of real capture (no permission needed)
  --source <spec>         without a daemon: monitor 0 shows none | display:N | window:TEXT
  --preset <name>         without a daemon: single | two | three      --one-to-one   1:1 pixel mapping
  --no-burn-in            disable the overlay orbit shift and idle dimming
  --anchor-scanout-ms <n> panel scan-out allowance added to head-motion prediction (default 4; a guess to tune on hardware)
  --anchor-no-predict     3DoF anchor: draw with the newest orientation as-is (no prediction)
  --fov-h <deg> | --fov-diag <deg> | --fov-preset <production|seeya_prototype>   panel FOV (derived targets, not measured)
  --work                  (with --screenshot) render the WORK scene from fake sources
  --sources a,b,c         (with --work) per-monitor sources     --demo-cards   add sample cards, toast and ticker
  --denied                (with --work) simulate a missing Screen Recording permission
  --request-permission    ask macOS for Screen Recording permission (shows the system prompt), then exit
  --open-permission-settings   open the Screen Recording settings page, then exit
  optics-gen-test <out.toml> [strength]   write a TEST warp mesh (not real lens data)

keys:  1-7 pick pattern  P/Tab/arrows cycle  0/Esc off  C calibrate  O optics on/off  Q quit
       WORK: L next layout  [ ] focus monitor  Z 1:1 / fit  arrows pan the 1:1 crop (shift = faster)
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
    // --version / --help first: no logging, no GPU, no window, no daemon connection, no files
    if glasses_proto::early_exit("glasses-compositor", HELP) {
        return;
    }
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
    let mut o = Options { preview: false, display: None, list_displays: false, scale: 0.5, eye: None, optics: None, port: 47810, token_file: None, no_daemon: false, pattern: None, exit_after: None, target_hz: None, fake_capture: false, source: None, preset: None, one_to_one: false, no_burn_in: false, fov_h_deg: None, request_permission: false, open_permission_settings: false, anchor_scanout_ms: 4.0, anchor_predict: true };
    let (mut work_shot, mut sources_arg, mut demo_cards, mut fov_diag, mut fov_preset, mut denied) = (false, None::<String>, false, None::<f32>, None::<glassesd::fov::FovPreset>, false);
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
            "--fake-capture" => o.fake_capture = true,
            "--source" => {
                let s = val("--source");
                o.source = Some(SourceSpec::parse(&s).unwrap_or_else(|e| { eprintln!("{e}"); std::process::exit(2) }));
            }
            "--preset" => {
                let n = val("--preset");
                o.preset = Some(Preset::parse(&n).unwrap_or_else(|| { eprintln!("unknown preset {n:?} (single, two, three)"); std::process::exit(2) }));
            }
            "--one-to-one" => o.one_to_one = true,
            "--no-burn-in" => o.no_burn_in = true,
            "--fov-h" => o.fov_h_deg = val("--fov-h").parse().ok(),
            "--fov-diag" => fov_diag = val("--fov-diag").parse().ok(),
            "--fov-preset" => {
                let n = val("--fov-preset");
                fov_preset = Some(match n.as_str() { "production" => glassesd::fov::FovPreset::Production, "seeya_prototype" => glassesd::fov::FovPreset::SeeyaPrototype, _ => { eprintln!("unknown FOV preset {n:?} (production, seeya_prototype)"); std::process::exit(2) } });
            }
            "--anchor-scanout-ms" => o.anchor_scanout_ms = val("--anchor-scanout-ms").parse().unwrap_or(4.0),
            "--anchor-no-predict" => o.anchor_predict = false,
            "--request-permission" => o.request_permission = true,
            "--open-permission-settings" => o.open_permission_settings = true,
            "--work" => work_shot = true,
            "--sources" => sources_arg = Some(val("--sources")),
            "--demo-cards" => demo_cards = true,
            "--denied" => denied = true,
            "--twod" => twod = true,
            "-h" | "--help" => return, // handled before startup
            other => { eprintln!("unknown option {other}\n\n{HELP}"); std::process::exit(2) }
        }
    }
    if o.request_permission {
        match glasses_compositor::capture::request_permission() {
            Ok(true) => println!("Screen Recording permission is granted."),
            Ok(false) => println!("Screen Recording permission is NOT granted yet. If a system prompt appeared, allow it; otherwise enable the app in System Settings -> Privacy & Security -> Screen & System Audio Recording, then restart it."),
            Err(e) => eprintln!("{e}"),
        }
        return;
    }
    if o.open_permission_settings {
        if let Err(e) = glasses_compositor::capture::open_permission_settings() {
            eprintln!("{e}");
        }
        return;
    }
    // panel FOV: explicit horizontal, else diagonal converted with the eye aspect, else a preset
    {
        let eye = o.eye.unwrap_or(EyeSize { w: 1920, h: 1080 });
        let cfg = glassesd::fov::DisplayCfg { preset: fov_preset, fov_h_deg: o.fov_h_deg, fov_diag_deg: fov_diag, ..Default::default() };
        match cfg.resolve(eye.w, eye.h) {
            Ok(f) => {
                if o.fov_h_deg.is_some() || fov_diag.is_some() || fov_preset.is_some() {
                    o.fov_h_deg = Some(f.h_deg);
                    eprintln!("panel FOV: {:.1} deg horizontal ({})", f.h_deg, f.source);
                }
            }
            Err(e) => { eprintln!("{e}"); std::process::exit(2) }
        }
    }
    if let (Some(path), true) = (shot.as_ref(), work_shot) {
        let eye = o.eye.unwrap_or(EyeSize { w: 1920, h: 1080 });
        let optics = match &o.optics { Some(p) => Optics::load(p).unwrap_or_else(|e| { eprintln!("{e}"); std::process::exit(2) }), None => Optics::default() };
        let sources: Vec<SourceSpec> = match &sources_arg {
            Some(s) => s.split(',').map(|x| SourceSpec::parse(x).unwrap_or_else(|e| { eprintln!("{e}"); std::process::exit(2) })).collect(),
            None => vec![SourceSpec::Display(0), SourceSpec::Window("Editor".into()), SourceSpec::Window("Terminal".into())],
        };
        let ctx = GpuContext::new_offscreen().unwrap_or_else(|e| { eprintln!("{e}"); std::process::exit(1) });
        eprintln!("GPU: {}", ctx.adapter_summary());
        let so = glasses_compositor::shot::ShotOpts { eye, preset: o.preset.unwrap_or(Preset::Single), sources, one_to_one: o.one_to_one, demo_cards, fov_h_deg: o.fov_h_deg.unwrap_or(glassesd::fov::PRODUCTION_H_DEG), optics, focus: 0, t: 1.0, permission_denied: denied };
        let img = glasses_compositor::shot::render_work(&ctx, &so).unwrap_or_else(|e| { eprintln!("{e}"); std::process::exit(1) });
        write_png(path, &img).unwrap_or_else(|e| { eprintln!("{e}"); std::process::exit(1) });
        println!("wrote {} ({}x{})", path.display(), img.w, img.h);
        return;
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
