include!("../../common/metrics.rs");
use metrics::*;

use iced::widget::scrollable::AbsoluteOffset;
use iced::widget::{column, container, operation, row, scrollable, stack, text, Id, Space};
use iced::{border, window, Background, Border, Color, Element, Length, Subscription, Task, Theme};
use std::sync::Mutex;
use std::time::Instant;

static REC: Mutex<Option<Recorder>> = Mutex::new(None);
static VIEWS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[derive(Debug, Clone)]
enum Msg {
    Tick(Instant),
}

struct App {
    rec: Recorder,
    offset: f32,
    full: bool, // BENCH_MODE=full -> build all 3000 tiles (no manual virtualization)
}

fn grid_id() -> Id {
    Id::new("grid")
}

fn boot() -> App {
    App {
        rec: REC.lock().unwrap().take().unwrap(),
        offset: 0.0,
        full: std::env::var("BENCH_MODE").as_deref() == Ok("full"),
    }
}

fn update(app: &mut App, msg: Msg) -> Task<Msg> {
    match msg {
        Msg::Tick(at) => {
            // `at` is the instant winit delivered RedrawRequested for this frame
            let _ = at;
            if app.rec.frame_at(Instant::now()) {
                app.rec.extra.push(("mode".into(), format!("\"{}\"", if app.full { "full" } else { "virtualized" })));
                app.rec.extra.push(("view_calls".into(), VIEWS.load(std::sync::atomic::Ordering::Relaxed).to_string()));
                app.rec.report();
                return iced::exit();
            }
            app.offset = (app.rec.anim_time() * SCROLL_SPEED) % content_height();
            operation::scroll_to(grid_id(), AbsoluteOffset { x: None, y: Some(app.offset) })
        }
    }
}

fn tile<'a>(i: usize) -> Element<'a, Msg> {
    let c = tile_color(i);
    let sq = container(Space::new().width(TILE).height(TILE)).style(move |_t: &Theme| container::Style {
        background: Some(Background::Color(Color::from_rgb(c[0], c[1], c[2]))),
        border: Border { color: Color::from_rgba(0.0, 0.0, 0.0, 0.18), width: 1.0, radius: border::radius(10.0) },
        ..Default::default()
    });
    column![
        sq,
        text(file_name(i)).size(12).width(Length::Fill).center().color(Color::from_rgb8(30, 30, 30)),
        text(file_size(i)).size(11).width(Length::Fill).center().color(Color::from_rgb8(120, 120, 125)),
    ]
    .spacing(2)
    .width(CELL_W)
    .height(CELL_H)
    .align_x(iced::Alignment::Center)
    .into()
}

fn view(app: &App) -> Element<'_, Msg> {
    VIEWS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let extra_rows = (WIN_H / CELL_H).ceil() as usize + 1; // wrap-around tail
    let total_rows = rows() + extra_rows;
    let (first, last) = if app.full {
        (0, total_rows)
    } else {
        let first = ((app.offset / CELL_H).floor() as usize).saturating_sub(1);
        (first, (first + extra_rows + 3).min(total_rows))
    };
    let mut col = column![Space::new().height(first as f32 * CELL_H)];
    for r in first..last {
        let rr = r % rows();
        let mut rw = row![];
        for c in 0..COLS {
            let i = rr * COLS + c;
            if i < TILE_COUNT {
                rw = rw.push(tile(i));
            }
        }
        col = col.push(rw);
    }
    col = col.push(Space::new().height((total_rows - last) as f32 * CELL_H));
    let grid = scrollable(container(col).padding(iced::Padding { top: 8.0, left: GRID_PAD_X, right: 0.0, bottom: 0.0 }))
        .id(grid_id())
        .width(Length::Fill)
        .height(Length::Fill);

    let mut side = column![].spacing(0).padding(iced::Padding { top: 52.0, left: 20.0, right: 0.0, bottom: 0.0 });
    for (k, s) in SIDEBAR_ITEMS.iter().enumerate() {
        let t = if k == 0 {
            text(*s).size(11).color(Color::from_rgb8(130, 130, 135))
        } else {
            text(*s).size(13).color(Color::from_rgb8(20, 20, 20))
        };
        side = side.push(container(t).height(28));
    }
    let panel = container(side).width(PANEL_W).height(Length::Fill).style(|_t: &Theme| container::Style {
        // no backdrop blur available in iced: plain translucent fill
        background: Some(Background::Color(Color::from_rgba(0.93, 0.93, 0.95, 0.55))),
        border: Border { color: Color::from_rgb(0.78, 0.78, 0.80), width: 0.0, radius: 0.0.into() },
        ..Default::default()
    });
    let edge = container(Space::new().width(1).height(Length::Fill)).style(|_t: &Theme| container::Style {
        background: Some(Background::Color(Color::from_rgb(0.78, 0.78, 0.80))),
        ..Default::default()
    });
    stack![grid, row![panel, edge]].into()
}

fn subscription(_app: &App) -> Subscription<Msg> {
    window::frames().map(Msg::Tick)
}

fn main() -> iced::Result {
    *REC.lock().unwrap() = Some(Recorder::new("iced"));
    iced::application(boot, update, view)
        .subscription(subscription)
        .title("bench-iced")
        .window_size((WIN_W, WIN_H))
        .resizable(false)
        .theme(|_: &App| Theme::Light)
        .style(|_: &App, _t: &Theme| iced::theme::Style {
            background_color: Color::from_rgb(0.97, 0.97, 0.98),
            text_color: Color::BLACK,
        })
        .run()
}
