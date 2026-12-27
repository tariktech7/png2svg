use super::*;
use crate::svg::Ring;
use crate::image::Rgba;

#[test]
fn a_polygon_ring_is_rasterised_with_the_even_odd_rule() {
    let ring = Ring::Polygon(vec![
        crate::curve::Point::from((1.0, 1.0)),
        crate::curve::Point::from((5.0, 1.0)),
        crate::curve::Point::from((5.0, 5.0)),
        crate::curve::Point::from((1.0, 5.0)),
    ]);
    let layers = vec![Layer {
        color: Rgba::new(255, 0, 0, 255),
        seams: Vec::new(),
        buried: Vec::new(),
        shades: Vec::new(),
        rings: vec![ring],
    }];
    let buf = rasterize_layers(&layers, 8, 8, 1);
    let at = |x: usize, y: usize| buf[(y * 8 + x) * 4 + 3];
    assert_eq!(at(0, 0), 0, "outside stays transparent");
    assert_eq!(at(3, 3), 255, "inside is filled");
}

/// The preview must show the ramp the SVG contains, not the flat colour
/// behind it.
#[test]
fn the_preview_paints_a_gradient() {
    let ring = Ring::Polygon(vec![
        crate::curve::Point::from((0.0, 0.0)),
        crate::curve::Point::from((8.0, 0.0)),
        crate::curve::Point::from((8.0, 8.0)),
        crate::curve::Point::from((0.0, 8.0)),
    ]);
    let layers = vec![Layer {
        color: Rgba::new(0, 0, 0, 255),
        seams: Vec::new(),
        buried: Vec::new(),
        shades: vec![crate::svg::Shade { rings: vec![0], seams: Vec::new(), gradient: crate::gradient::Gradient {
            shape: crate::gradient::Shape::Linear {
                x1: 0.0,
                y1: 0.0,
                x2: 8.0,
                y2: 0.0,
            },
            stops: vec![
                (0.0, Rgba::new(0, 0, 0, 255)),
                (1.0, Rgba::new(255, 255, 255, 255)),
            ],
        } }],
        rings: vec![ring],
    }];
    let buf = rasterize_layers(&layers, 8, 8, 1);
    let at = |x: usize, y: usize| buf[(y * 8 + x) * 4];
    assert!(at(1, 4) < 80, "the left side is dark: {}", at(1, 4));
    assert!(at(6, 4) > 180, "the right side is bright: {}", at(6, 4));
    assert!(at(1, 4) < at(6, 4), "the ramp runs left to right");
}

/// The preview buffer must carry the alpha of a translucent layer, so the
/// checkerboard behind the picture shows through exactly as in the file.
#[test]
fn the_preview_keeps_transparency() {
    let ring = Ring::Polygon(vec![
        crate::curve::Point::from((2.0, 2.0)),
        crate::curve::Point::from((6.0, 2.0)),
        crate::curve::Point::from((6.0, 6.0)),
        crate::curve::Point::from((2.0, 6.0)),
    ]);
    let layers = vec![Layer {
        color: Rgba::new(200, 30, 30, 128),
        seams: Vec::new(),
        buried: Vec::new(),
        shades: Vec::new(),
        rings: vec![ring],
    }];
    let buf = rasterize_layers(&layers, 8, 8, 1);
    let alpha = |x: usize, y: usize| buf[(y * 8 + x) * 4 + 3];
    assert_eq!(alpha(4, 4), 128, "half transparent stays half transparent");
    assert_eq!(alpha(0, 0), 0, "outside stays fully transparent");
    assert_eq!(buf[(4 * 8 + 4) * 4], 200, "the colour stays unblended");
}

/// Drive the real window for one frame, without a window.
fn frame_full(
    app: &mut EditorApp,
    ctx: &egui::Context,
    events: Vec<egui::Event>,
    time: f64,
) -> egui::FullOutput {
    let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1280.0, 840.0));
    let input = egui::RawInput {
        screen_rect: Some(screen),
        events,
        time: Some(time),
        ..Default::default()
    };
    ctx.run(input, |ctx| app.frame(ctx))
}

fn texts_of(out: &egui::FullOutput) -> Vec<String> {
    let mut found = Vec::new();
    for clipped in &out.shapes {
        text_of(&clipped.shape, &mut found);
    }
    found
}

/// Drive the real window for one frame, without a window, and give back the
/// texts it painted. This is what a window test looks at.
fn frame_texts(
    app: &mut EditorApp,
    ctx: &egui::Context,
    events: Vec<egui::Event>,
) -> Vec<String> {
    texts_of(&frame_full(app, ctx, events, 0.0))
}

fn text_of(shape: &egui::Shape, out: &mut Vec<String>) {
    match shape {
        egui::Shape::Text(t) => out.push(t.galley.text().to_string()),
        egui::Shape::Vec(items) => items.iter().for_each(|s| text_of(s, out)),
        _ => {}
    }
}

/// The first frame is the start window: it says what to do and opens
/// nothing by itself.
#[test]
fn the_start_window_shows_what_to_do() {
    let ctx = egui::Context::default();
    let mut app = EditorApp::blank(&ctx);
    app.restore_checked = true; // a test never reads the real autosave
    let texts = frame_texts(&mut app, &ctx, Vec::new());
    let says = |want: &str| texts.iter().any(|t| t.contains(want));
    assert!(says("Drop a picture here"), "{texts:?}");
    assert!(says("Open a picture"), "one button does the first step: {texts:?}");
    assert!(says("Ctrl+O"), "the ways to open are named: {texts:?}");
    assert!(says("Ctrl+click"), "the start says how to pick several: {texts:?}");
    assert!(app.editor.is_none(), "nothing is opened by itself");
    let again = frame_texts(&mut app, &ctx, Vec::new());
    assert!(
        again.iter().any(|t| t.contains("Drop a picture here")),
        "the start stays the start: {again:?}"
    );
}

/// The session a close left behind is offered inside the window, not as a
/// system box that stands in front of it.
#[test]
fn a_left_over_session_is_offered_inside_the_window() {
    let ctx = egui::Context::default();
    let mut app = EditorApp::blank(&ctx);
    app.restore_checked = true;
    app.restore_offer = Some((PathBuf::from("left.pspj"), "12 minutes ago".to_string()));
    // The first frame sizes the panel; the window repaints on its own for
    // the first seconds, so the second frame is what the user sees.
    frame_texts(&mut app, &ctx, Vec::new());
    let texts = frame_texts(&mut app, &ctx, Vec::new());
    let says = |want: &str| texts.iter().any(|t| t.contains(want));
    assert!(says("12 minutes ago"), "{texts:?}");
    assert!(texts.iter().any(|t| t.trim() == "Restore"), "{texts:?}");
    assert!(texts.iter().any(|t| t.trim() == "Discard"), "{texts:?}");
    assert!(
        app.restore_offer.is_some(),
        "an offer stays until it is answered"
    );
}

/// A picture in the window: both panes are captioned, and the SVG exists
/// before the first frame is drawn.
#[test]
fn a_loaded_picture_paints_both_halves() {
    let ctx = egui::Context::default();
    let mut app = EditorApp::blank(&ctx);
    app.restore_checked = true;
    let (w, h) = (24usize, 18usize);
    let mut img = Image::blank(w, h);
    for y in 0..h {
        for x in 0..w {
            img.pixels[y * w + x] = if x < w / 2 {
                Rgba::new(20, 40, 200, 255)
            } else {
                Rgba::new(240, 240, 240, 255)
            };
        }
    }
    app.apply_built(built(&img, 1));
    app.view = ViewMode::Split;
    assert!(app.editor.is_some(), "tracing produces an editor");
    assert!(app.svg.starts_with("<?xml"), "the SVG is written");
    let texts = frame_texts(&mut app, &ctx, Vec::new());
    assert!(texts.iter().any(|t| t.contains("Original")), "{texts:?}");
    assert!(texts.iter().any(|t| t == "Result"), "{texts:?}");
}

/// A pending result preview from the first frame must still be collected
/// after switching to Original, or a request for a screenshot waits forever.
#[test]
fn a_hidden_preview_finishes_before_the_next_screenshot() {
    let ctx = egui::Context::default();
    let mut app = EditorApp::blank(&ctx);
    app.restore_checked = true;
    let mut image = Image::blank(24, 18);
    for (i, pixel) in image.pixels.iter_mut().enumerate() {
        *pixel = if i % 24 < 12 {
            Rgba::new(0, 255, 255, 255)
        } else {
            Rgba::new(255, 0, 255, 255)
        };
    }
    app.apply_built(built(&image, 1));
    app.view = ViewMode::Result;
    let _ = frame_full(&mut app, &ctx, Vec::new(), 0.0);
    // The first frame always queues the result job; even if the worker has
    // finished already, its answer cannot be received during that frame.
    assert!(app.lenses[Side::Result as usize].busy());
    app.pose("original");
    app.shot_target = Some(PathBuf::from("unused-screenshot-path.bmp"));
    app.shot_frames = 4;
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
    let mut time = 0.0;
    loop {
        time += 0.02;
        let output = frame_full(&mut app, &ctx, Vec::new(), time);
        let requested = output.viewport_output.values().any(|viewport| {
            viewport.commands.iter().any(|c| matches!(c, egui::ViewportCommand::Screenshot))
        });
        if requested {
            assert!(app.lenses.iter().all(|l| !l.busy()));
            assert!(app.lenses[Side::Result as usize].settled());
            assert!(app.lenses[Side::Original as usize].settled());
            break;
        }
        assert!(std::time::Instant::now() < deadline, "hidden preview blocked screenshot");
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
}

/// The batch window runs real files, one per frame, and says what happened.
#[test]
fn the_batch_window_converts_a_folder() {
    let ctx = egui::Context::default();
    let mut app = EditorApp::blank(&ctx);
    app.restore_checked = true;
    let dir = std::env::temp_dir().join(format!("png2svg-batchwin-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/logo.png");
    for name in ["a.png", "b.png"] {
        std::fs::copy(&fixture, dir.join(name)).expect("fixture");
    }
    let jobs = crate::batch::jobs_for(&[dir.join("a.png"), dir.join("b.png")], &Config::default());
    assert_eq!(jobs.len(), 2, "two pictures picked");
    app.batch = Some(BatchUi {
        folder: dir.display().to_string(),
        jobs,
        next: 0,
        results: Vec::new(),
        skipped: 0,
        overwrite: true,
        cfg: app.current_cfg(),
        visible: true,
        started: std::time::Instant::now(),
        rx: None,
        finished: false,
    });
    // The work runs on a thread of its own; the frames only collect it.
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while app.batch.as_ref().map_or(false, |b| !b.finished) {
        assert!(std::time::Instant::now() < deadline, "the run hangs");
        frame_texts(&mut app, &ctx, Vec::new());
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    assert!(dir.join("a.svg").exists(), "the first SVG is written");
    assert!(dir.join("b.svg").exists(), "the second SVG is written");
    let texts = frame_texts(&mut app, &ctx, Vec::new());
    assert!(
        texts.iter().any(|t| t.contains("Batch finished: 2 written")),
        "{texts:?}"
    );
    assert!(!texts.iter().any(|t| t.contains("Batch") && t.contains("failed, 0 skipped") && !t.contains("0 failed")), "nothing fails");
    let _ = std::fs::remove_dir_all(&dir);
}

fn fixture_app(ctx: &egui::Context) -> EditorApp {
    let mut app = EditorApp::blank(ctx);
    app.restore_checked = true;
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/logo.png");
    app.open_path(&path);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    while app.loading.is_some() {
        assert!(std::time::Instant::now() < deadline, "the load hangs");
        frame_texts(&mut app, ctx, Vec::new());
        std::thread::sleep(std::time::Duration::from_millis(5));
    }
    app
}

fn key_event(key: egui::Key, pressed: bool) -> egui::Event {
    egui::Event::Key {
        key,
        physical_key: None,
        pressed,
        repeat: false,
        modifiers: egui::Modifiers::default(),
    }
}

#[test]
fn a_new_picture_gets_its_own_settings_until_a_slider_moves() {
    let ctx = egui::Context::default();
    let mut app = fixture_app(&ctx);
    assert_eq!(app.cfg.colors, 4, "a four-colour logo gets four colours");
    assert!(app.auto_active());
    assert!(app.recent[0].ends_with("logo.png"), "{:?}", app.recent);
    app.cfg.corner_deg = 80.0;
    assert!(!app.auto_active(), "the user's own value is not overruled");
}

#[test]
fn actual_size_is_one_picture_pixel_per_point_and_keeps_the_middle() {
    let ctx = egui::Context::default();
    let mut app = fixture_app(&ctx);
    frame_texts(&mut app, &ctx, Vec::new());
    let img = app.original.clone().unwrap();
    app.apply_built(built(&img, 2));
    app.fit_pending = true;
    frame_texts(&mut app, &ctx, Vec::new());
    let middle = |app: &EditorApp| (app.stage / 2.0 - app.pan) / app.zoom;
    let before = middle(&app);
    app.actual_size();
    assert!((app.percent() - 100.0).abs() < 0.01, "{}", app.percent());
    assert!((app.zoom - 0.5).abs() < 1e-4, "traced at 2x: {}", app.zoom);
    assert!((middle(&app) - before).length() < 0.1, "the middle stays");
}

#[test]
fn the_file_size_switch_reaches_the_document() {
    let ctx = egui::Context::default();
    let mut app = fixture_app(&ctx);
    let smallest = app.svg.len();
    app.trace_cfg.optimize = 0;
    app.render();
    assert!(app.svg.len() > smallest, "{} is not above {smallest}", app.svg.len());
}

#[test]
fn a_batch_waits_for_start() {
    let ctx = egui::Context::default();
    let mut app = EditorApp::blank(&ctx);
    app.restore_checked = true;
    app.open_batch(&[Path::new(env!("CARGO_MANIFEST_DIR")).join("testdata/logo.png")]);
    for _ in 0..3 {
        frame_texts(&mut app, &ctx, Vec::new());
    }
    let batch = app.batch.as_ref().expect("the window is open");
    assert!(batch.rx.is_none() && batch.results.is_empty() && batch.skipped == 0);
}

/// The x of the column's left edge, read from the line the panel draws
/// there every frame.
fn panel_edge(out: &egui::FullOutput) -> Option<f32> {
    out.shapes
        .iter()
        .filter_map(|clipped| match &clipped.shape {
            egui::Shape::LineSegment { points, .. } => {
                let (a, b) = (points[0], points[1]);
                let vertical = (a.x - b.x).abs() < 0.5 && (a.y - b.y).abs() > 100.0;
                vertical.then_some(a.x)
            }
            _ => None,
        })
        .fold(None, |best: Option<f32>, x| Some(best.map_or(x, |b| b.max(x))))
}

/// A drag on the model draws small and quick, then sharp again once the hand
/// lets go.
#[test]
fn a_drag_draws_the_model_small_until_the_hand_lets_go() {
    let bytes = std::fs::read("testdata/logo.png").expect("testdata/logo.png");
    let img = crate::decode::decode_image(&bytes).expect("decode");
    let made = built(&img, 1);
    let ctx = egui::Context::default();
    let mut app = EditorApp::blank(&ctx);
    app.restore_checked = true;
    app.apply_built(made);
    app.open_preview();
    frame_full(&mut app, &ctx, Vec::new(), 0.0);
    frame_full(&mut app, &ctx, Vec::new(), 0.1);
    let sharp = app.preview.as_ref().unwrap().tex.as_ref().unwrap().size();
    // A point inside the picture of the open preview window.
    let at = egui::pos2(630.0, 400.0);
    let press = |pressed: bool, pos: egui::Pos2| egui::Event::PointerButton {
        pos,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::default(),
    };
    frame_full(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(at), press(true, at)],
        0.2,
    );
    let moved = at + egui::vec2(30.0, 12.0);
    frame_full(&mut app, &ctx, vec![egui::Event::PointerMoved(moved)], 0.3);
    let quick = app.preview.as_ref().unwrap().tex.as_ref().unwrap().size();
    assert!(
        quick[0] * 2 <= sharp[0] + 4,
        "a drag draws about half the width: {sharp:?} -> {quick:?}"
    );
    frame_full(&mut app, &ctx, vec![press(false, moved)], 0.4);
    let after = app.preview.as_ref().unwrap().tex.as_ref().unwrap().size();
    assert!(
        after[0] + 4 >= sharp[0],
        "the sharp picture comes back: {after:?}"
    );
}

/// A folded section stays folded after a restart.
#[test]
fn a_folded_section_comes_back_folded() {
    let ctx = egui::Context::default();
    let mut app = EditorApp::blank(&ctx);
    app.restore_checked = true;
    // Nothing is folded yet: every section starts as it is drawn.
    assert!(app.folded_now(&ctx).is_empty());
    // The user folds Shape away.
    ctx.data_mut(|d| d.insert_temp(section_id("Shape"), false));
    assert_eq!(app.folded_now(&ctx), vec!["Shape".to_string()]);
    // The next start reads that from the window file and seeds it.
    let next = egui::Context::default();
    let mut again = EditorApp::blank(&next);
    again.closed_sections = vec!["Shape".to_string()];
    again.seed_sections(&next);
    assert_eq!(
        next.data(|d| d.get_temp::<bool>(section_id("Shape"))),
        Some(false),
        "Shape opens folded"
    );
    assert_eq!(
        next.data(|d| d.get_temp::<bool>(section_id("Export"))),
        Some(true),
        "and the others open as usual"
    );
    // Opening it again takes it out of the list.
    next.data_mut(|d| d.insert_temp(section_id("Shape"), true));
    assert!(again.folded_now(&next).is_empty());
}

/// A double click on the edge of the properties column puts its width back.
#[test]
fn a_double_click_on_the_panel_edge_restores_the_start_width() {
    let ctx = egui::Context::default();
    let mut app = EditorApp::blank(&ctx);
    app.restore_checked = true;
    app.panel_width = 240.0;
    let out = frame_full(&mut app, &ctx, Vec::new(), 0.0);
    let edge = panel_edge(&out).expect("the column draws its edge");
    let at = egui::pos2(edge, 400.0);
    let press = |pressed: bool| egui::Event::PointerButton {
        pos: at,
        button: egui::PointerButton::Primary,
        pressed,
        modifiers: egui::Modifiers::default(),
    };
    frame_full(
        &mut app,
        &ctx,
        vec![egui::Event::PointerMoved(at), press(true), press(false)],
        0.10,
    );
    // The second click inside the double-click window is the double click.
    frame_full(&mut app, &ctx, vec![press(true), press(false)], 0.20);
    assert_eq!(
        app.panel_width,
        crate::window::START_PANEL_WIDTH,
        "the width is back to the start"
    );
    let out = frame_full(&mut app, &ctx, Vec::new(), 0.30);
    let now = panel_edge(&out).expect("the column draws its edge");
    // The column is wider again, so its left edge moved further left.
    assert!(
        now < edge - 40.0,
        "the column itself is back at the start width: {edge} -> {now}"
    );
}

/// The open preview follows the shape while the user works on it: one
/// point moves, the next frame shows the new model.
#[test]
fn the_open_preview_rebuilds_when_a_point_moves() {
    let bytes = std::fs::read("testdata/logo.png").expect("testdata/logo.png");
    let img = crate::decode::decode_image(&bytes).expect("decode");
    let ctx = egui::Context::default();
    let mut app = EditorApp::blank(&ctx);
    app.restore_checked = true;
    app.apply_built(built(&img, 1));
    app.open_preview();
    frame_full(&mut app, &ctx, Vec::new(), 0.0);

    // The amount of material changes when one point of an area moves, so a
    // rebuilt model cannot have the same volume as the old one.
    let volume = |app: &EditorApp| {
        let p = app.preview.as_ref().expect("a preview");
        crate::meshcheck::check(&p.tris).volume_mm3
    };
    let before = volume(&app);
    let areas: usize = app.layers.iter().map(|l| l.rings.len()).sum();

    // Eight pixels to the right on the outer edge: the same number of
    // areas, a visibly wider model.
    let moved = {
        let layer = Arc::make_mut(&mut app.layers).first_mut().expect("a layer");
        match layer.rings.first_mut().expect("a ring") {
            crate::svg::Ring::Polygon(points) => {
                let widest = points
                    .iter_mut()
                    .max_by(|a, b| a.0.total_cmp(&b.0))
                    .expect("a point");
                widest.0 += 8.0;
                widest.0
            }
            crate::svg::Ring::Cubic(curves) => {
                let point = curves
                    .iter_mut()
                    .flat_map(|c| c.iter_mut())
                    .max_by(|a, b| a.x.total_cmp(&b.x))
                    .expect("a point");
                point.x += 8.0;
                point.x
            }
        }
    };
    assert!(moved.is_finite());
    assert_eq!(
        app.layers.iter().map(|l| l.rings.len()).sum::<usize>(),
        areas,
        "only the shape changed"
    );

    frame_full(&mut app, &ctx, Vec::new(), 0.0);
    let after = volume(&app);
    assert!(
        (after - before).abs() > 0.001,
        "the preview must show the new shape: {before} -> {after} (moved point at {moved} px)"
    );
}

#[test]
fn the_check_finds_a_closed_solid() {
    let bytes = std::fs::read("testdata/logo.png").expect("testdata/logo.png");
    let img = crate::decode::decode_image(&bytes).expect("decode");
    let made = built(&img, 1);
    let mut app = EditorApp::blank(&egui::Context::default());
    app.apply_built(made);
    let (width_mm, height_mm) = app.print_size();
    let options = crate::stl::Options {
        width_mm,
        height_mm,
        thickness_mm: app.stl_thickness,
        step_mm: crate::stl::DEFAULT_STEP_MM,
        back: app.stl_back,
    };
    let ed = app.editor.as_ref().expect("editor");
    let (tris, _colours, report) =
        crate::stl::build_coloured(&app.layers, ed.width, ed.height, &options)
            .expect("the traced logo must become a solid");
    let c = crate::meshcheck::check(&tris);
    assert!(c.watertight(), "the logo prints as one closed solid: {c:?}");
    assert_eq!(c.open_edges, 0);
    assert!(c.volume_mm3 > 0.0, "material inside, not outside: {c:?}");
    // The panel's 100 mm plate, 3 mm thick, plus the raised areas: 30 cm3.
    assert!(c.cm3() > 28.0 && c.cm3() < 32.0, "volume {}", c.cm3());
    assert!((c.size_mm[0] - width_mm).abs() < 0.02, "{c:?}");
    assert!((c.size_mm[2] - report.top_mm).abs() < 1e-6, "{c:?}");
    assert!(c.summary().starts_with("watertight"), "{}", c.summary());
}

/// The window turns its own layers into one 3MF part per colour.
#[test]
fn the_window_writes_one_part_per_colour() {
    let bytes = std::fs::read("testdata/logo.png").expect("testdata/logo.png");
    let img = crate::decode::decode_image(&bytes).expect("decode");
    let made = built(&img, 1);
    let mut app = EditorApp::blank(&egui::Context::default());
    app.apply_built(made);
    let (width_mm, height_mm) = app.print_size();
    let options = crate::stl::Options {
        width_mm,
        height_mm,
        thickness_mm: app.stl_thickness,
        step_mm: crate::stl::DEFAULT_STEP_MM,
        back: app.stl_back,
    };
    let ed = app.editor.as_ref().expect("editor");
    let (tris, colours, report) =
        crate::stl::build_coloured(&app.layers, ed.width, ed.height, &options)
            .expect("the traced logo must become a solid");
    let parts = crate::threemf::parts_from(&tris, &colours);
    assert_eq!(
        parts.iter().map(|p| p.tris.len()).sum::<usize>(),
        report.triangles,
        "no triangle is lost when the model is split by colour"
    );
    assert_eq!(parts[0].name, "body", "the plate is the first part");
    assert!(
        parts.len() >= 3,
        "the logo has a body and its colours: {}",
        parts.len()
    );
    let bytes = crate::threemf::encode(&parts, "logo");
    assert!(bytes.starts_with(b"PK\x03\x04"));
    assert!(
        String::from_utf8_lossy(&bytes).contains("3D/3dmodel.model"),
        "the package holds the model"
    );
}

/// The preview opens with the model the panel describes and draws it.
#[test]
fn the_preview_window_draws_the_print() {
    let bytes = std::fs::read("testdata/logo.png").expect("testdata/logo.png");
    let img = crate::decode::decode_image(&bytes).expect("decode");
    let made = built(&img, 1);
    let ctx = egui::Context::default();
    let mut app = EditorApp::blank(&ctx);
    app.restore_checked = true;
    app.apply_built(made);
    app.open_preview();
    let p = app.preview.as_ref().expect("the preview is open");
    assert!(!p.tris.is_empty(), "the solid is built: {:?}", p.error);
    assert!(p.error.is_none(), "{:?}", p.error);
    // The first frame sizes the window; the second is what the user sees.
    frame_texts(&mut app, &ctx, Vec::new());
    let texts = frame_texts(&mut app, &ctx, Vec::new());
    let says = |want: &str| texts.iter().any(|t| t.contains(want));
    assert!(says("3D preview"), "{texts:?}");
    assert!(says("drag to turn"), "{texts:?}");
    let p = app.preview.as_ref().unwrap();
    assert!(p.tex.is_some(), "the model is drawn into a texture");
    // A turn draws a new picture instead of showing the old one.
    let before = p.image_key;
    app.preview.as_mut().unwrap().view.orbit(70.0, 20.0);
    frame_texts(&mut app, &ctx, Vec::new());
    let p = app.preview.as_ref().unwrap();
    assert_ne!(p.image_key, before, "a turn redraws the model");
}

/// The window hands its own layers to the STL writer: no second trace, one
/// object, and a file a slicer can open.
#[test]
fn a_loaded_picture_becomes_one_stl_object() {
    let bytes = std::fs::read("testdata/logo.png").expect("testdata/logo.png");
    let img = crate::decode::decode_image(&bytes).expect("decode");
    let made = built(&img, 1);
    let mut app = EditorApp::blank(&egui::Context::default());
    app.apply_built(made);
    assert!(!app.layers.is_empty(), "the layers arrive with the document");

    let (width_mm, height_mm) = app.print_size();
    let options = crate::stl::Options {
        width_mm,
        height_mm,
        thickness_mm: app.stl_thickness,
        step_mm: crate::stl::DEFAULT_STEP_MM,
        back: app.stl_back,
    };
    let ed = app.editor.as_ref().expect("editor");
    let (tris, report) = crate::stl::build(&app.layers, ed.width, ed.height, &options)
        .expect("the traced logo must become a solid");
    assert_eq!(tris.len(), report.triangles);
    assert!(report.triangles > 0, "a solid needs triangles");
    assert!(
        (report.width_mm - width_mm).abs() < 1e-9,
        "the printed width is the one the panel shows"
    );

    let dir = std::env::temp_dir().join(format!("png2svg-gui-stl-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("logo.stl");
    std::fs::write(&path, crate::stl::encode(&tris)).unwrap();
    let len = std::fs::metadata(&path).unwrap().len() as usize;
    assert_eq!(len, 84 + tris.len() * 50, "a binary STL: header, count, faces");
    let _ = std::fs::remove_dir_all(&dir);
}

/// The printed height follows the picture until the box is cleared.
#[test]
fn the_print_height_follows_the_picture_until_the_box_is_cleared() {
    let ctx = egui::Context::default();
    let mut app = EditorApp::blank(&ctx);
    // 400 x 200 px: twice as wide as tall.
    app.original = Some(Arc::new(Image {
        width: 400,
        height: 200,
        pixels: vec![Rgba::new(0, 0, 0, 255); 400 * 200],
    }));
    app.stl_keep = true;
    app.stl_width = 80.0;
    assert_eq!(
        app.print_size(),
        (80.0, 40.0),
        "the height follows the picture, so nothing is stretched"
    );
    app.stl_keep = false;
    app.stl_height = 60.0;
    assert_eq!(
        app.print_size(),
        (80.0, 60.0),
        "with the box cleared both numbers are the user's"
    );
}

/// A window closed maximised must not come back 1920 wide in a 1280 screen.
#[test]
fn a_maximized_close_keeps_the_shape_the_user_chose() {
    let previous = crate::window::WindowState {
        width: 1000.0,
        height: 700.0,
        x: Some(10.0),
        y: Some(20.0),
        maximized: false,
        panel_width: crate::window::START_PANEL_WIDTH,
        closed_sections: vec!["Shape".to_string()],
        recent: Vec::new(),
        format: crate::export::Format::Png,
    };
    let screen = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(1920.0, 1040.0));
    let state = window_state(Some(screen), Some(screen), Some(true), previous);
    assert!(state.maximized);
    assert_eq!(
        (state.width, state.height),
        (1000.0, 700.0),
        "the screen size is not the window size"
    );
    assert_eq!(state.sane_pos(), Some((10.0, 20.0)));
}

/// A normal close remembers both the size and the corner.
#[test]
fn a_normal_close_remembers_where_the_window_was() {
    let inner = egui::Rect::from_min_size(egui::pos2(120.0, 80.0), egui::vec2(1100.0, 720.0));
    let outer = egui::Rect::from_min_size(egui::pos2(112.0, 48.0), egui::vec2(1116.0, 752.0));
    let state = window_state(
        Some(inner),
        Some(outer),
        Some(false),
        crate::window::WindowState::default(),
    );
    assert_eq!((state.width, state.height), (1100.0, 720.0));
    assert_eq!(state.sane_pos(), Some((112.0, 48.0)));
    assert!(!state.maximized);
}

/// A shrink below the minimum is not a window the next start should open.
#[test]
fn a_window_below_the_minimum_keeps_its_old_size() {
    let previous = crate::window::WindowState {
        width: 1000.0,
        height: 700.0,
        ..crate::window::WindowState::default()
    };
    let tiny = egui::Rect::from_min_size(egui::pos2(0.0, 0.0), egui::vec2(200.0, 100.0));
    let state = window_state(Some(tiny), None, Some(false), previous);
    assert_eq!((state.width, state.height), (1000.0, 700.0));
}

/// A preset that only moves the curve settings must not ask for a new
/// palette: that is what keeps the merge history alive.
#[test]
fn a_curve_only_preset_keeps_the_label_map() {
    let mut cfg = Config::default();
    cfg.mode = crate::quantize::Mode::Color;
    cfg.colors = 8;
    cfg.kmeans = 8;
    cfg.alpha_threshold = 4;
    let before = quantise_key(&cfg);
    cfg.apply_overlay(&PresetKind::Logo.bundle(), Source::Preset);
    assert_eq!(quantise_key(&cfg), before, "logo on 8 colours keeps the label map");
    assert_eq!(cfg.corner_deg, 50.0, "the curves still change");
}

/// A preset that changes the palette size does need one, and the window has
/// to say that the history goes.
#[test]
fn a_palette_preset_needs_a_new_label_map() {
    let mut cfg = Config::default();
    assert_eq!(cfg.colors, 16);
    let before = quantise_key(&cfg);
    cfg.apply_overlay(&PresetKind::Photo.bundle(), Source::Preset);
    assert_ne!(quantise_key(&cfg), before);
    assert_eq!(cfg.colors, 64);
}

/// A fixed palette is part of the label map, so swapping it has to count.
#[test]
fn a_fixed_palette_is_part_of_the_key() {
    let mut cfg = Config::default();
    let before = quantise_key(&cfg);
    cfg.palette = vec![crate::image::Rgba { r: 1, g: 2, b: 3, a: 255 }];
    assert_ne!(quantise_key(&cfg), before);
}

/// A click on a weak spot must land that spot in the middle of the pane.
#[test]
fn a_spot_lands_in_the_middle_of_the_pane() {
    let pane = egui::vec2(200.0, 100.0);
    let spot = (10.0f32, 5.0f32);
    let zoom = 4.0f32;
    let pan = pan_to_centre(pane, spot, zoom);
    let on_screen = egui::vec2(spot.0, spot.1) * zoom + pan;
    assert!((on_screen.x - pane.x / 2.0).abs() < 1e-4, "{on_screen:?}");
    assert!((on_screen.y - pane.y / 2.0).abs() < 1e-4, "{on_screen:?}");
}

// ------------------------------------------------------- colours and areas ----

/// Trace a picture the way the window does, in four colours.
fn built(img: &Image, upscale: u32) -> Built {
    let cfg = Config { colors: 4, ..tuned_cfg() };
    build_document(Arc::new(img.clone()), cfg, upscale, 0.0, Some("logo.png"), false)
}

/// Where a text stands in the frame.
fn find_text(out: &egui::FullOutput, want: &str) -> Option<egui::Pos2> {
    fn look(shape: &egui::Shape, want: &str) -> Option<egui::Pos2> {
        match shape {
            egui::Shape::Text(t) if t.galley.text() == want => Some(t.visual_bounding_rect().center()),
            egui::Shape::Vec(items) => items.iter().find_map(|s| look(s, want)),
            _ => None,
        }
    }
    out.shapes.iter().find_map(|c| look(&c.shape, want))
}

/// A hand on mouse and keyboard.
struct Hand {
    ctx: egui::Context,
    time: f64,
}

impl Hand {
    fn new() -> (Hand, EditorApp) {
        let hand = Hand { ctx: egui::Context::default(), time: 0.0 };
        let mut app = fixture_app(&hand.ctx);
        for _ in 0..3 {
            frame_texts(&mut app, &hand.ctx, Vec::new());
        }
        (hand, app)
    }

    fn frame(&mut self, app: &mut EditorApp, modifiers: egui::Modifiers, events: Vec<egui::Event>) -> egui::FullOutput {
        // Slow enough that two clicks never count as a double click.
        self.time += 0.4;
        let input = egui::RawInput {
            screen_rect: Some(egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1280.0, 840.0))),
            time: Some(self.time),
            modifiers,
            events,
            ..Default::default()
        };
        self.ctx.run(input, |ctx| app.frame(ctx))
    }

    fn button(pos: egui::Pos2, pressed: bool, modifiers: egui::Modifiers) -> egui::Event {
        egui::Event::PointerButton { pos, button: egui::PointerButton::Primary, pressed, modifiers }
    }

    fn click(&mut self, app: &mut EditorApp, at: egui::Pos2, modifiers: egui::Modifiers) {
        self.frame(app, modifiers, vec![egui::Event::PointerMoved(at)]);
        self.frame(app, modifiers, vec![Hand::button(at, true, modifiers)]);
        self.frame(app, modifiers, vec![Hand::button(at, false, modifiers)]);
    }

    fn drag(&mut self, app: &mut EditorApp, from: egui::Pos2, to: egui::Pos2) {
        let none = egui::Modifiers::NONE;
        self.frame(app, none, vec![egui::Event::PointerMoved(from)]);
        self.frame(app, none, vec![Hand::button(from, true, none)]);
        self.frame(app, none, vec![egui::Event::PointerMoved(from.lerp(to, 0.5))]);
        self.frame(app, none, vec![egui::Event::PointerMoved(to)]);
        self.frame(app, none, vec![Hand::button(to, false, none)]);
    }

    fn key(&mut self, app: &mut EditorApp, key: egui::Key) {
        self.frame(app, egui::Modifiers::NONE, vec![key_event(key, true)]);
        self.frame(app, egui::Modifiers::NONE, vec![key_event(key, false)]);
    }

    /// The swatch of a colour in the palette.
    fn swatch(&mut self, app: &mut EditorApp, index: usize) -> (i32, egui::Pos2) {
        let label = app.swatches().list[index].0;
        let hex = app.colour_of(label).to_hex();
        let out = self.frame(app, egui::Modifiers::NONE, Vec::new());
        (label, find_text(&out, &hex).unwrap_or_else(|| panic!("{hex} stands in the palette")))
    }
}

/// The whole point of the palette: click one, Ctrl+click another, merge.
#[test]
fn ctrl_click_picks_several_colours_and_the_button_merges_them() {
    let (mut hand, mut app) = Hand::new();
    let (a, at_a) = hand.swatch(&mut app, 0);
    let (b, at_b) = hand.swatch(&mut app, 1);
    let before = app.used_colours();
    hand.click(&mut app, at_a, egui::Modifiers::NONE);
    assert_eq!(app.colours, [a]);
    hand.click(&mut app, at_b, egui::Modifiers::COMMAND);
    assert_eq!(app.colours, [a, b]);
    // A second Ctrl+click takes it away again.
    hand.click(&mut app, at_b, egui::Modifiers::COMMAND);
    assert_eq!(app.colours, [a]);
    hand.click(&mut app, at_b, egui::Modifiers::COMMAND);

    let out = hand.frame(&mut app, egui::Modifiers::NONE, Vec::new());
    let button = find_text(&out, "Merge colours").expect("the button stands under the palette");
    let svg = app.svg.clone();
    hand.click(&mut app, button, egui::Modifiers::NONE);
    assert_eq!(app.used_colours(), before - 1);
    assert_ne!(app.svg, svg, "the SVG follows");
    assert!(app.nothing_picked());
    app.undo();
    assert_eq!(app.used_colours(), before, "one step back");
    assert_eq!(app.svg, svg);
}

#[test]
fn several_colours_are_removed_in_one_step() {
    let (mut hand, mut app) = Hand::new();
    let before = app.used_colours();
    let (_, a) = hand.swatch(&mut app, 0);
    let (_, b) = hand.swatch(&mut app, 2);
    hand.click(&mut app, a, egui::Modifiers::NONE);
    hand.click(&mut app, b, egui::Modifiers::COMMAND);
    let out = hand.frame(&mut app, egui::Modifiers::NONE, Vec::new());
    let button = find_text(&out, "Remove colours").expect("the button stands under the palette");
    hand.click(&mut app, button, egui::Modifiers::NONE);
    assert_eq!(app.used_colours(), before - 2);
    app.undo();
    assert_eq!(app.used_colours(), before);
    app.redo();
    assert_eq!(app.used_colours(), before - 2);
}

#[test]
fn shift_click_takes_everything_in_between() {
    let (mut hand, mut app) = Hand::new();
    let (_, first) = hand.swatch(&mut app, 0);
    let (_, third) = hand.swatch(&mut app, 2);
    hand.click(&mut app, first, egui::Modifiers::NONE);
    hand.click(&mut app, third, egui::Modifiers::SHIFT);
    assert_eq!(app.colours.len(), 3);
    hand.key(&mut app, egui::Key::I);
    assert_eq!(app.colours.len(), app.used_colours() - 3, "I picks the others");
    hand.key(&mut app, egui::Key::S);
    assert_eq!(app.colours.len(), app.used_colours() - 2, "S adds a similar one");
    hand.key(&mut app, egui::Key::Escape);
    assert!(app.nothing_picked());
}

#[test]
fn a_colour_dropped_on_another_becomes_that_one() {
    let (mut hand, mut app) = Hand::new();
    let before = app.used_colours();
    let (a, from) = hand.swatch(&mut app, 0);
    let (b, to) = hand.swatch(&mut app, 3);
    hand.drag(&mut app, from, to);
    assert_eq!(app.used_colours(), before - 1);
    let left: Vec<i32> = app.swatches().list.iter().map(|s| s.0).collect();
    assert!(left.contains(&b) && !left.contains(&a), "{a} became {b}: {left:?}");
}

/// The same hand on the picture instead of the palette.
#[test]
fn ctrl_click_works_on_the_picture() {
    let (mut hand, mut app) = Hand::new();
    let screen = |app: &EditorApp, label: i32| {
        let ed = app.editor.as_ref().unwrap();
        // A pixel with four equal neighbours, away from the bar at the bottom.
        let inside = |i: usize| {
            let (x, y) = (i % ed.width, i / ed.width);
            x > 2 && y > 2 && x + 3 < ed.width && y < ed.height * 3 / 4
                && [i - 2, i + 2, i - 2 * ed.width, i + 2 * ed.width, i].iter().all(|&n| ed.labels[n] == label)
        };
        let i = (0..ed.labels.len()).find(|&i| inside(i)).expect("a flat spot");
        let at = egui::vec2((i % ed.width) as f32 + 0.5, (i / ed.width) as f32 + 0.5);
        // The stage starts right of the rail and under the title row.
        egui::pos2(88.0, 48.0) + app.pan + at * app.zoom
    };
    let (a, b) = (app.swatches().list[0].0, app.swatches().list[1].0);
    let (at_a, at_b) = (screen(&app, a), screen(&app, b));
    hand.click(&mut app, at_a, egui::Modifiers::NONE);
    assert_eq!(app.colours, [a]);
    hand.click(&mut app, at_b, egui::Modifiers::COMMAND);
    assert_eq!(app.colours, [a, b]);
    assert!(app.veil.is_some(), "the rest is dimmed");
    hand.key(&mut app, egui::Key::M);
    assert!(app.nothing_picked());
    assert!(app.status.contains("Merged 2 colours"), "{}", app.status);

    // With the area tool the same click picks one area, and a box several.
    hand.key(&mut app, egui::Key::A);
    assert!(app.tool == Tool::Area);
    hand.click(&mut app, at_a, egui::Modifiers::NONE);
    assert_eq!(app.selection.len(), 1);
    let corner = egui::pos2(88.0, 48.0) + app.pan - egui::vec2(6.0, 6.0);
    let (w, h) = app.editor.as_ref().map(|e| (e.width as f32, e.height as f32)).unwrap();
    let end = corner + egui::vec2(w, h) * app.zoom + egui::vec2(12.0, 12.0);
    hand.drag(&mut app, corner, end);
    assert_eq!(app.selection.len(), app.editor.as_ref().unwrap().components().len());
}

#[test]
fn a_new_colour_is_one_step_however_long_the_hand_tries() {
    let (_, mut app) = Hand::new();
    let label = app.swatches().list[1].0;
    let old = app.colour_of(label);
    let ed = app.editor.as_mut().unwrap();
    ed.recolour(label, Rgba::new(1, 2, 3, 255), true);
    ed.recolour(label, Rgba::new(0, 200, 90, 255), false);
    app.render();
    assert!(app.svg.contains("#00c85a"), "the SVG has the new colour");
    app.undo();
    assert_eq!(app.colour_of(label), old);
    assert!(!app.svg.contains("#00c85a"));
}

/// The slider with edits: similar shades are merged, the edits stay.
#[test]
fn fewer_colours_keep_the_edits() {
    let (_, mut app) = Hand::new();
    app.colours = vec![app.swatches().list[0].0];
    app.remove();
    let gone = app.editor.as_ref().unwrap().labels.iter().filter(|&&l| l < 0).count();
    assert!(gone > 0);
    app.set_colours(2);
    assert_eq!(app.used_colours(), 2);
    let still = app.editor.as_ref().unwrap().labels.iter().filter(|&&l| l < 0).count();
    assert_eq!(still, gone);
}

/// Many clicks in a row: the last one wins, and no file is older than it.
#[test]
fn the_svg_is_never_older_than_the_last_edit() {
    let (_, mut app) = Hand::new();
    app.redraw = true;
    app.order_drawing();
    app.pick_all();
    app.remove();
    app.finish_drawing();
    assert!(!app.svg.contains("<path"), "everything was removed: {}", app.svg);
}

#[test]
fn the_keys_in_the_menus_work() {
    let (mut hand, mut app) = Hand::new();
    assert!(app.view == ViewMode::Result, "the result is shown first");
    for (key, view) in [
        (egui::Key::Num2, ViewMode::Split),
        (egui::Key::Num3, ViewMode::Side),
        (egui::Key::Num4, ViewMode::Original),
        (egui::Key::Num1, ViewMode::Result),
    ] {
        hand.key(&mut app, key);
        assert!(app.view == view, "{key:?}");
    }
    hand.key(&mut app, egui::Key::F1);
    assert!(app.show_help);
    hand.key(&mut app, egui::Key::Escape);
    let zoom = app.zoom;
    hand.key(&mut app, egui::Key::Plus);
    assert!(app.zoom > zoom);
    hand.key(&mut app, egui::Key::Num0);
    assert!((app.zoom - zoom).abs() < 1e-4, "0 fits the picture again");
    hand.key(&mut app, egui::Key::G);
    assert!(app.status.contains("touches the edge"), "the logo has no background: {}", app.status);
}

/// The seam can be dragged, and moved with the arrow keys.
#[test]
fn the_seam_moves_by_hand_and_by_key() {
    let (mut hand, mut app) = Hand::new();
    hand.key(&mut app, egui::Key::Num2);
    assert_eq!(app.wipe, 0.5);
    hand.key(&mut app, egui::Key::ArrowRight);
    assert!((app.wipe - 0.52).abs() < 1e-6, "{}", app.wipe);
    let at = egui::pos2(88.0 + app.stage.x * app.wipe, 300.0);
    hand.drag(&mut app, at, at + egui::vec2(-200.0, 0.0));
    assert!(app.wipe < 0.4, "{}", app.wipe);
    assert!(app.nothing_picked(), "a drag on the seam picks nothing");
    let before = app.wipe;
    hand.key(&mut app, egui::Key::Num1);
    hand.key(&mut app, egui::Key::ArrowRight);
    assert_eq!(app.wipe, before, "no seam, no move");
}

/// Original and result are drawn for the pixels of the screen, at any zoom.
#[test]
fn both_pictures_are_drawn_sharp_at_every_zoom() {
    let (mut hand, mut app) = Hand::new();
    hand.key(&mut app, egui::Key::Num2);
    for zoom in [0.4, 1.0, 7.0] {
        app.zoom_to(zoom);
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
        let sharp = |l: &Lens| l.settled() && (l.scale().unwrap_or(0.0) - zoom as f64).abs() < 1e-5;
        while !app.lenses.iter().all(sharp) {
            assert!(std::time::Instant::now() < deadline, "never sharp at {zoom}");
            std::thread::sleep(std::time::Duration::from_millis(5));
            hand.frame(&mut app, egui::Modifiers::NONE, Vec::new());
        }
    }
}

/// A project keeps the state before the edits, so the borders stay sharp.
#[test]
fn a_saved_session_comes_back_as_it_was() {
    let (_, mut app) = Hand::new();
    app.colours = app.swatches().list.iter().take(2).map(|s| s.0).collect();
    app.merge();
    let project = app.collect_project().expect("a session");
    assert!(project.origin.is_some());
    let bytes = project.encode().unwrap();
    let mut again = EditorApp::blank(&egui::Context::default());
    again.apply_project(crate::project::Project::decode(&bytes).unwrap());
    assert_eq!(again.svg, app.svg);
}

/// A sticker in the window is a sticker in every file, and the 3D print stays
/// what it was.
#[test]
fn a_sticker_is_shown_and_written() {
    let bytes = std::fs::read("testdata/logo.png").expect("testdata/logo.png");
    let img = crate::decode::decode_image(&bytes).expect("decode");
    let dir = std::env::temp_dir().join(format!("png2svg-sticker-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut app = EditorApp::blank(&egui::Context::default());
    app.apply_built(built(&img, 1));
    app.input = Some(dir.join("logo.png"));
    let plain = app.svg.clone();
    app.remove_background();
    app.cfg.art.make = crate::art::Make::Sticker;
    app.trace_cfg.art = app.cfg.art;
    app.render();
    assert!(app.svg.contains("CutContour"), "the line to cut along");
    assert_eq!((app.art.ground, app.art.layers.len()), (1, app.layers.len() + 1));
    app.cfg.format = crate::export::Format::Png;
    app.quick_export();
    // Not over the picture it came from.
    let png = std::fs::read(dir.join("logo-new.png")).unwrap();
    let made = crate::decode::decode_image(&png).unwrap();
    assert_eq!((made.width, made.height), (app.art.frame.width, app.art.frame.height));

    // Back to the picture, with its background.
    app.cfg.art.make = crate::art::Make::Picture;
    app.trace_cfg.art = app.cfg.art;
    app.undo();
    app.render();
    assert_eq!(app.svg, plain);
    let _ = std::fs::remove_dir_all(&dir);
}
