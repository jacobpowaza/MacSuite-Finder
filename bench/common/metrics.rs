// Shared benchmark metrics helper. Copied (via include!) into each bench project.
// std-only so every project can use it without extra dependencies.
#[allow(dead_code)]
pub mod metrics {
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    pub const RUN_SECS: f64 = 10.0;
    /// 1.5 * (1/144 s) in milliseconds
    pub const LONG_FRAME_MS: f64 = 1.5 * 1000.0 / 144.0;

    pub const COLS: usize = 10;
    pub const TILE_COUNT: usize = 3000;
    pub const CELL_W: f32 = 116.0;
    pub const CELL_H: f32 = 140.0;
    pub const TILE: f32 = 96.0;
    pub const GRID_PAD_X: f32 = 20.0;
    pub const SCROLL_SPEED: f32 = 600.0; // px/s
    pub const WIN_W: f32 = 1200.0;
    pub const WIN_H: f32 = 800.0;
    pub const PANEL_W: f32 = 260.0;

    pub fn rows() -> usize {
        TILE_COUNT.div_ceil(COLS)
    }
    pub fn content_height() -> f32 {
        rows() as f32 * CELL_H
    }
    pub fn file_name(i: usize) -> String {
        format!("File {i}.txt")
    }
    pub fn file_size(i: usize) -> String {
        format!("{} KB", (i * 37) % 997 + 1)
    }
    /// deterministic pastel tile colour (r,g,b) 0..1
    pub fn tile_color(i: usize) -> [f32; 3] {
        let h = (i as f32 * 0.137) % 1.0;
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
    pub const SIDEBAR_ITEMS: [&str; 10] = [
        "Favorites", "AirDrop", "Recents", "Applications", "Desktop", "Documents",
        "Downloads", "iCloud Drive", "Network", "Trash",
    ];

    fn now_ns() -> u128 {
        SystemTime::now().duration_since(UNIX_EPOCH).unwrap().as_nanos()
    }

    /// CPU ticks (utime+stime) of this process from /proc/self/stat
    pub fn cpu_ticks() -> u64 {
        let s = std::fs::read_to_string("/proc/self/stat").unwrap_or_default();
        // fields after the ")" of comm
        let rest = s.rsplit_once(')').map(|x| x.1).unwrap_or("");
        let f: Vec<&str> = rest.split_whitespace().collect();
        // rest[0] is field 3 (state); utime = field 14 -> idx 11, stime = 15 -> idx 12
        let u: u64 = f.get(11).and_then(|v| v.parse().ok()).unwrap_or(0);
        let st: u64 = f.get(12).and_then(|v| v.parse().ok()).unwrap_or(0);
        u + st
    }

    pub fn status_kb(key: &str) -> u64 {
        let s = std::fs::read_to_string("/proc/self/status").unwrap_or_default();
        for l in s.lines() {
            if let Some(v) = l.strip_prefix(key) {
                return v.trim_start_matches(':').trim().trim_end_matches("kB").trim().parse().unwrap_or(0);
            }
        }
        0
    }

    pub struct Recorder {
        pub name: &'static str,
        main_start: Instant,
        t0_ns: Option<u128>, // BENCH_T0 (unix ns) set by launcher right before spawn
        pub first_frame: Option<Instant>,
        first_frame_since_t0_ms: f64,
        first_frame_since_main_ms: f64,
        cpu_at_first: u64,
        last_frame: Option<Instant>,
        pub intervals_ms: Vec<f64>,
        pub cpu_ms: Vec<f64>,
        pub extra: Vec<(String, String)>,
        done: bool,
    }

    impl Recorder {
        pub fn new(name: &'static str) -> Self {
            let t0_ns = std::env::var("BENCH_T0").ok().and_then(|v| v.parse().ok());
            Self {
                name,
                main_start: Instant::now(),
                t0_ns,
                first_frame: None,
                first_frame_since_t0_ms: f64::NAN,
                first_frame_since_main_ms: f64::NAN,
                cpu_at_first: 0,
                last_frame: None,
                intervals_ms: Vec::with_capacity(4096),
                cpu_ms: Vec::with_capacity(4096),
                extra: vec![],
                done: false,
            }
        }

        /// Seconds since first frame (0 before first frame) - drives the scroll animation.
        pub fn anim_time(&self) -> f32 {
            self.first_frame.map(|f| f.elapsed().as_secs_f32()).unwrap_or(0.0)
        }

        /// Call once per presented/painted frame. Returns true when the run is over.
        pub fn frame(&mut self) -> bool {
            self.frame_at(Instant::now())
        }

        pub fn frame_at(&mut self, now: Instant) -> bool {
            if self.first_frame.is_none() {
                self.first_frame = Some(now);
                self.first_frame_since_main_ms = (now - self.main_start).as_secs_f64() * 1e3;
                if let Some(t0) = self.t0_ns {
                    self.first_frame_since_t0_ms = (now_ns().saturating_sub(t0)) as f64 / 1e6;
                }
                self.cpu_at_first = cpu_ticks();
            }
            if let Some(l) = self.last_frame {
                self.intervals_ms.push((now - l).as_secs_f64() * 1e3);
            }
            self.last_frame = Some(now);
            self.finished()
        }

        pub fn cpu_frame(&mut self, d: Duration) {
            self.cpu_ms.push(d.as_secs_f64() * 1e3);
        }

        pub fn finished(&self) -> bool {
            self.first_frame.map(|f| f.elapsed().as_secs_f64() >= RUN_SECS).unwrap_or(false)
        }

        pub fn report(&mut self) {
            if self.done {
                return;
            }
            self.done = true;
            let run = self.first_frame.map(|f| f.elapsed().as_secs_f64()).unwrap_or(0.0);
            let cpu_steady = (cpu_ticks() - self.cpu_at_first) as f64 / 100.0;
            let mut j = String::from("{");
            j += &format!("\"framework\":\"{}\",", self.name);
            j += &format!("\"first_frame_ms_since_spawn\":{:.1},", nanz(self.first_frame_since_t0_ms));
            j += &format!("\"first_frame_ms_since_main\":{:.1},", self.first_frame_since_main_ms);
            j += &format!("\"run_s\":{:.3},", run);
            j += &format!("\"frames\":{},", self.intervals_ms.len() + 1);
            j += &format!("\"avg_fps\":{:.1},", self.intervals_ms.len() as f64 / run.max(1e-9));
            j += &format!("\"interval_ms\":{},", stats(&self.intervals_ms));
            let long = self.intervals_ms.iter().filter(|&&x| x > LONG_FRAME_MS).count();
            j += &format!("\"long_frames_gt_10_42ms\":{},", long);
            if !self.cpu_ms.is_empty() {
                j += &format!("\"cpu_frame_ms\":{},", stats(&self.cpu_ms));
            }
            j += &format!("\"steady_cpu_percent\":{:.1},", cpu_steady / run.max(1e-9) * 100.0);
            j += &format!("\"vm_hwm_kb\":{},", status_kb("VmHWM"));
            j += &format!("\"threads\":{},", status_kb("Threads"));
            for (k, v) in &self.extra {
                j += &format!("\"{k}\":{v},");
            }
            j.pop();
            j += "}";
            println!("BENCH_JSON {j}");
        }
    }

    fn nanz(v: f64) -> f64 {
        if v.is_nan() { -1.0 } else { v }
    }

    pub fn stats(v: &[f64]) -> String {
        if v.is_empty() {
            return "null".into();
        }
        let mut s = v.to_vec();
        s.sort_by(|a, b| a.partial_cmp(b).unwrap());
        let p = |q: f64| s[((s.len() - 1) as f64 * q).round() as usize];
        let mean = s.iter().sum::<f64>() / s.len() as f64;
        format!(
            "{{\"mean\":{:.3},\"p50\":{:.3},\"p95\":{:.3},\"p99\":{:.3},\"max\":{:.3}}}",
            mean, p(0.5), p(0.95), p(0.99), s[s.len() - 1]
        )
    }
}
