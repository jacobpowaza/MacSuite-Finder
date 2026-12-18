include!("../../common/metrics.rs");
use metrics::*;

use gtk4 as gtk;
use gtk::prelude::*;
use gtk::{gdk, glib};
use std::cell::RefCell;
use std::rc::Rc;
use std::time::Instant;

const HUE_CLASSES: usize = 24;

fn css() -> String {
    let mut s = String::from(
        "window { background: #f7f7fa; }
         .tile { border-radius: 10px; border: 1px solid rgba(0,0,0,0.18); min-width: 96px; min-height: 96px; }
         .name { font-size: 12px; color: rgb(30,30,30); }
         .size { font-size: 11px; color: rgb(120,120,125); }
         gridview, gridview > child { background: transparent; padding: 0; }
         .panel { background: rgba(237,237,242,0.55); border-right: 1px solid rgb(199,199,204); }
         .side { font-size: 13px; color: rgb(20,20,20); min-height: 28px; }
         .side.header { font-size: 11px; color: rgb(130,130,135); }
         .backdrop { filter: blur(16px); }
         .backdrop-bg { background: #f7f7fa; }
         .css-backdrop { backdrop-filter: blur(16px); }
        ",
    );
    // per-tile colours are quantised into hue classes (per-widget CSS providers would be far too slow)
    for k in 0..HUE_CLASSES {
        // find a representative tile index whose colour bucket == k
        let c = tile_color_for_hue(k as f32 / HUE_CLASSES as f32);
        s += &format!(
            ".h{k} {{ background: rgb({},{},{}); }}\n",
            (c[0] * 255.0) as u8,
            (c[1] * 255.0) as u8,
            (c[2] * 255.0) as u8
        );
    }
    s
}

fn tile_color_for_hue(h: f32) -> [f32; 3] {
    // same formula as metrics::tile_color but from hue directly
    let (s, v) = (0.45, 0.95);
    let hh = h * 6.0;
    let c = v * s;
    let x = c * (1.0 - ((hh % 2.0) - 1.0).abs());
    let (r, g, b) = match hh as i32 {
        0 => (c, x, 0.0),
        1 => (x, c, 0.0),
        2 => (0.0, c, x),
        3 => (0.0, x, c),
        4 => (x, 0.0, c),
        _ => (c, 0.0, x),
    };
    let m = v - c;
    [r + m, g + m, b + m]
}

fn hue_class(i: usize) -> usize {
    let h = (i as f32 * 0.137) % 1.0;
    ((h * HUE_CLASSES as f32) as usize).min(HUE_CLASSES - 1)
}

struct State {
    rec: Recorder,
    binds: u64,
    pres: Vec<f64>,       // presentation-time intervals from GdkFrameTimings (ms)
    last_pres: i64,
    last_counter_checked: i64,
    first_paint: Option<Instant>,
    tick_at: Option<Instant>,
}

fn build(app: &gtk::Application, rec: Rc<RefCell<Option<Recorder>>>) {
    let provider = gtk::CssProvider::new();
    provider.load_from_string(&css());
    gtk::style_context_add_provider_for_display(
        &gdk::Display::default().unwrap(),
        &provider,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );

    let win = gtk::ApplicationWindow::builder()
        .application(app)
        .title("bench-gtk4")
        .default_width(WIN_W as i32)
        .default_height(WIN_H as i32)
        .resizable(false)
        .build();

    // ---- model + virtualised GridView ----
    let names: Vec<String> = (0..TILE_COUNT).map(|i| i.to_string()).collect();
    let refs: Vec<&str> = names.iter().map(|s| s.as_str()).collect();
    let model = gtk::StringList::new(&refs);
    let state = Rc::new(RefCell::new(State {
        rec: rec.borrow_mut().take().unwrap(),
        binds: 0,
        pres: Vec::with_capacity(4096),
        last_pres: 0,
        last_counter_checked: 0,
        first_paint: None,
        tick_at: None,
    }));

    let factory = gtk::SignalListItemFactory::new();
    factory.connect_setup(|_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        let bx = gtk::Box::new(gtk::Orientation::Vertical, 2);
        bx.set_size_request(CELL_W as i32, CELL_H as i32);
        bx.set_margin_top(8);
        let tile = gtk::Box::new(gtk::Orientation::Vertical, 0);
        tile.add_css_class("tile");
        tile.set_halign(gtk::Align::Center);
        tile.set_size_request(TILE as i32, TILE as i32);
        let name = gtk::Label::new(None);
        name.add_css_class("name");
        let size = gtk::Label::new(None);
        size.add_css_class("size");
        bx.append(&tile);
        bx.append(&name);
        bx.append(&size);
        item.set_child(Some(&bx));
    });
    let st = state.clone();
    factory.connect_bind(move |_, item| {
        let item = item.downcast_ref::<gtk::ListItem>().unwrap();
        let i: usize = item.item().unwrap().downcast::<gtk::StringObject>().unwrap().string().parse().unwrap();
        let bx = item.child().unwrap();
        let tile = bx.first_child().unwrap();
        let name = tile.next_sibling().unwrap().downcast::<gtk::Label>().unwrap();
        let size = name.next_sibling().unwrap().downcast::<gtk::Label>().unwrap();
        for k in 0..HUE_CLASSES {
            tile.remove_css_class(&format!("h{k}"));
        }
        tile.add_css_class(&format!("h{}", hue_class(i)));
        name.set_text(&file_name(i));
        size.set_text(&file_size(i));
        st.borrow_mut().binds += 1;
    });
    let grid = gtk::GridView::new(Some(gtk::NoSelection::new(Some(model))), Some(factory));
    grid.set_min_columns(COLS as u32);
    grid.set_max_columns(COLS as u32);
    grid.set_margin_start(GRID_PAD_X as i32);
    let scroller = gtk::ScrolledWindow::builder()
        .child(&grid)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .hexpand(true)
        .build();

    // ---- overlay panel: blurred copy of the grid (WidgetPaintable + CSS filter: blur) + tint ----
    // BENCH_BLUR: 1/unset = WidgetPaintable + CSS filter:blur, 0 = plain tint, css = try CSS backdrop-filter
    let blur_env = std::env::var("BENCH_BLUR").unwrap_or_default();
    let css_backdrop = blur_env == "css";
    let blur_mode = blur_env != "0" && !css_backdrop;
    let overlay = gtk::Overlay::new();
    overlay.set_child(Some(&scroller));
    // A ScrolledWindow with EXTERNAL policies is the simplest stock way to clip an
    // oversized child (the 1200x800 backdrop picture) to the 260px panel.
    let panel_clip = gtk::ScrolledWindow::builder()
        .hscrollbar_policy(gtk::PolicyType::External)
        .vscrollbar_policy(gtk::PolicyType::External)
        .propagate_natural_width(false)
        .halign(gtk::Align::Start)
        .valign(gtk::Align::Fill)
        .width_request(PANEL_W as i32)
        .build();
    let panel_stack = gtk::Overlay::new();
    panel_stack.set_overflow(gtk::Overflow::Hidden);
    if blur_mode {
        panel_stack.add_css_class("backdrop-bg");
    }
    if blur_mode {
        let paintable = gtk::WidgetPaintable::new(Some(&scroller));
        let pic = gtk::Picture::for_paintable(&paintable);
        pic.set_can_shrink(false);
        pic.set_content_fit(gtk::ContentFit::Fill);
        pic.set_halign(gtk::Align::Start);
        pic.set_valign(gtk::Align::Start);
        pic.set_size_request(WIN_W as i32, WIN_H as i32);
        pic.add_css_class("backdrop");
        panel_stack.set_child(Some(&pic));
    } else {
        panel_stack.set_child(Some(&gtk::Box::new(gtk::Orientation::Vertical, 0)));
    }
    let panel = gtk::Box::new(gtk::Orientation::Vertical, 0);
    panel.add_css_class("panel");
    if css_backdrop {
        panel.add_css_class("css-backdrop");
    }
    panel.set_size_request(PANEL_W as i32, -1);
    panel.set_halign(gtk::Align::Fill);
    panel.set_valign(gtk::Align::Fill);
    let side = gtk::Box::new(gtk::Orientation::Vertical, 0);
    side.set_margin_top(52 - 7);
    side.set_margin_start(20);
    for (k, s) in SIDEBAR_ITEMS.iter().enumerate() {
        let l = gtk::Label::new(Some(s));
        l.set_xalign(0.0);
        l.add_css_class("side");
        if k == 0 {
            l.add_css_class("header");
        }
        side.append(&l);
    }
    panel.append(&side);
    panel_stack.add_overlay(&panel);
    panel_clip.set_child(Some(&panel_stack));
    panel_stack.set_vexpand(true);
    overlay.add_overlay(&panel_clip);
    win.set_child(Some(&overlay));

    // ---- per-frame: animate scroll from the frame clock tick ----
    let st = state.clone();
    let app2 = app.clone();
    let start_scroll: Rc<RefCell<Option<Instant>>> = Rc::new(RefCell::new(None));
    win.add_tick_callback(move |w, clock| {
        let now = Instant::now();
        let mut guard = st.borrow_mut();
        let s = &mut *guard;
        let done = s.rec.frame_at(now);
        s.tick_at = Some(now);
        // harvest real presentation timestamps for completed earlier frames
        let cur = clock.frame_counter();
        let mut c = s.last_counter_checked.max(cur - 30);
        while c < cur - 2 {
            if let Some(t) = clock.timings(c) {
                if !t.is_complete() {
                    break;
                }
                let p = t.presentation_time();
                if p > 0 {
                    if s.last_pres > 0 {
                        let d = (p - s.last_pres) as f64 / 1000.0;
                        s.pres.push(d);
                    }
                    s.last_pres = p;
                }
            }
            c += 1;
        }
        s.last_counter_checked = c;
        let adj = scroller.vadjustment();
        let range = (adj.upper() - adj.page_size()).max(1.0);
        let _ = start_scroll.borrow_mut().get_or_insert(now);
        let v = ((s.rec.anim_time() * SCROLL_SPEED) as f64) % range;
        drop(guard);
        adj.set_value(v); // may synchronously rebind list items (which borrow `st`)
        let mut guard = st.borrow_mut();
        let s = &mut *guard;
        if done {
            let sz = (w.width(), w.height());
            let renderer = w.native().and_then(|n| n.renderer()).map(|r| r.type_().name().to_string()).unwrap_or_default();
            s.rec.extra.push(("window_px".into(), format!("[{},{}]", sz.0, sz.1)));
            s.rec.extra.push(("gsk_renderer".into(), format!("\"{renderer}\"")));
            s.rec.extra.push(("blur".into(), format!("\"{}\"", if css_backdrop { "css-backdrop-filter" } else if blur_mode { "widgetpaintable+filter" } else { "none" })));
            let b = s.binds.to_string();
            s.rec.extra.push(("item_binds".into(), b));
            s.rec.extra.push(("content_height".into(), format!("{:.0}", adj.upper())));
            let p = stats(&s.pres);
            s.rec.extra.push(("presentation_interval_ms".into(), p));
            let long = s.pres.iter().filter(|&&x| x > LONG_FRAME_MS).count();
            s.rec.extra.push(("presentation_long_frames".into(), long.to_string()));
            if let Some(fp) = s.first_paint {
                let ff = s.rec.first_frame.unwrap();
                s.rec.extra.push(("first_paint_minus_first_tick_ms".into(), format!("{:.2}", (fp - ff).as_secs_f64() * 1e3)));
            }
            s.rec.report();
            app2.quit();
            return glib::ControlFlow::Break;
        }
        glib::ControlFlow::Continue
    });
    let st = state.clone();
    win.connect_realize(move |w| {
        let st = st.clone();
        if let Some(clock) = w.frame_clock() {
            clock.connect_after_paint(move |_| {
                let mut s = st.borrow_mut();
                let now = Instant::now();
                if s.first_paint.is_none() {
                    s.first_paint = Some(now);
                }
                // tick -> after-paint = update + layout + snapshot + GSK render/submit on the main thread
                if let Some(t) = s.tick_at.take() {
                    s.rec.cpu_frame(now - t);
                }
            });
        }
    });
    win.present();
}

fn main() -> glib::ExitCode {
    let rec = Rc::new(RefCell::new(Some(Recorder::new("gtk4"))));
    let app = gtk::Application::builder()
        .application_id("dev.bench.gtk4")
        .flags(gtk::gio::ApplicationFlags::NON_UNIQUE)
        .build();
    app.connect_activate(move |a| build(a, rec.clone()));
    app.run_with_args::<&str>(&[])
}
