use std::collections::HashMap;
use std::fs;
use std::io::{self, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant, SystemTime};

use clap::Parser;
use crossterm::{
    cursor,
    event::{self, Event, KeyCode, KeyModifiers},
    execute, queue,
    style::{Color, Print, ResetColor, SetForegroundColor},
    terminal::{self, ClearType},
};

const DEFAULT_GLYPHS: &[&str] = &["<", ">", "^", "v", "-", "|"];
const DEFAULT_COLORS: &[&str] = &["#89b4fa", "#a6e3a1", "#f5c2e7", "#f9e2af", "#94e2d5"];

#[derive(Parser, Debug)]
#[command(name = "cfish", version, about = "ASCII fish roaming your terminal")]
struct Cli {
    /// Number of fishes
    #[arg(short = 'f', long = "fishes")]
    fishes: Option<usize>,
    /// Global speed multiplier
    #[arg(short = 's', long = "speed")]
    speed: Option<f32>,
    /// Render frames per second
    #[arg(long = "fps")]
    fps: Option<u32>,
    /// Trail length (ticks)
    #[arg(long = "trail")]
    trail: Option<usize>,
    /// Disable trails
    #[arg(long = "no-trail")]
    no_trail: bool,
    /// Override color for all fishes (hex like #89b4fa or name)
    #[arg(long = "color")]
    color: Option<String>,
}

#[derive(Debug, Clone)]
struct Config {
    colors: Vec<String>,
    fishes: usize,
    speed: f32,
    fps: u32,
    trail: usize,
    glyphs: Vec<String>,
}

impl Default for Config {
    fn default() -> Self {
        Config {
            colors: DEFAULT_COLORS.iter().map(|s| s.to_string()).collect(),
            fishes: 1,
            speed: 1.0,
            fps: 30,
            trail: 8,
            glyphs: DEFAULT_GLYPHS.iter().map(|s| s.to_string()).collect(),
        }
    }
}

#[derive(serde::Deserialize, Default)]
struct RawConfig {
    colors: Option<Vec<String>>,
    fishes: Option<usize>,
    speed: Option<f32>,
    fps: Option<u32>,
    trail: Option<usize>,
    glyphs: Option<Vec<String>>,
}

fn config_path() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".config")))?;
    Some(base.join("cfish").join("config.toml"))
}

fn load_config() -> (Config, Option<SystemTime>) {
    let mut cfg = Config::default();
    let mut mtime = None;
    if let Some(p) = config_path()
        && let Ok(text) = fs::read_to_string(&p)
    {
        if let Ok(raw) = toml::from_str::<RawConfig>(&text) {
            if let Some(c) = raw.colors
                && !c.is_empty()
            {
                cfg.colors = c;
            }
            if let Some(v) = raw.fishes {
                cfg.fishes = v.max(1);
            }
            if let Some(v) = raw.speed {
                cfg.speed = v;
            }
            if let Some(v) = raw.fps {
                cfg.fps = v.clamp(1, 240);
            }
            if let Some(v) = raw.trail {
                cfg.trail = v;
            }
            if let Some(g) = raw.glyphs
                && !g.is_empty()
            {
                cfg.glyphs = g;
            }
        }
        mtime = fs::metadata(&p).and_then(|m| m.modified()).ok();
    }
    (cfg, mtime)
}

fn parse_color(s: &str) -> Color {
    let s = s.trim();
    if let Some(hex) = s.strip_prefix('#')
        && hex.len() == 6
        && let Ok(v) = u32::from_str_radix(hex, 16)
    {
        return Color::Rgb {
            r: ((v >> 16) & 0xff) as u8,
            g: ((v >> 8) & 0xff) as u8,
            b: (v & 0xff) as u8,
        };
    }
    match s.to_ascii_lowercase().as_str() {
        "black" => Color::Black,
        "red" => Color::Red,
        "green" => Color::Green,
        "yellow" => Color::Yellow,
        "blue" => Color::Blue,
        "magenta" => Color::Magenta,
        "cyan" => Color::Cyan,
        "white" => Color::White,
        "gray" | "grey" => Color::Grey,
        _ => Color::Cyan,
    }
}

// eight quantized directions, dx,dy in {-1,0,1}
fn dir_delta(dir: f32) -> (i32, i32) {
    let idx = (((dir / (std::f32::consts::TAU / 8.0)).round() as i32) % 8 + 8) % 8;
    match idx {
        0 => (1, 0),
        1 => (1, 1),
        2 => (0, 1),
        3 => (-1, 1),
        4 => (-1, 0),
        5 => (-1, -1),
        6 => (0, -1),
        _ => (1, -1),
    }
}

const HEADING_GLYPHS: [&str; 8] = [">", "\\", "v", "/", "<", "\\", "^", "/"];

fn glyph_for(dir: f32, glyphs: &[String]) -> char {
    let idx = (((dir / (std::f32::consts::TAU / 8.0)).round() as i32) % 8 + 8) % 8;
    let fallback = HEADING_GLYPHS[idx as usize];
    glyphs
        .get(idx as usize)
        .and_then(|s| s.chars().next())
        .or_else(|| fallback.chars().next())
        .unwrap_or('>')
}

struct Fish {
    x: f32,
    y: f32,
    dir: f32,
    speed: f32,
    color: Color,
    target: (f32, f32),
    trail: Vec<(u16, u16)>,
    wag: bool,
}

impl Fish {
    fn new(w: u16, h: u16, speed_mult: f32, colors: &[Color], seed: u64) -> Self {
        // xorshift seed -> per-fish distinct spawn
        let mut s = seed
            .wrapping_mul(6364136223846793005)
            .wrapping_add(1442695040888963407)
            | 1;
        let mut next = || {
            s ^= s << 13;
            s ^= s >> 7;
            s ^= s << 17;
            s
        };
        let r = next() as usize;
        let x = (r % w.max(1) as usize) as f32;
        let y = ((r >> 16) % h.max(1) as usize) as f32;
        let dir = ((r >> 8) % 32) as f32 / 32.0 * std::f32::consts::TAU;
        let color = colors[(r >> 4) % colors.len().max(1)];
        Fish {
            x,
            y,
            dir,
            speed: (0.6 + ((r >> 24) % 100) as f32 / 100.0) * speed_mult,
            color,
            target: (x, y),
            trail: Vec::new(),
            wag: (r & 1) == 0,
        }
    }

    fn step(&mut self, w: u16, h: u16, tick: u64, global_speed: f32) {
        // pick new target on arrival
        let dx = self.target.0 - self.x;
        let dy = self.target.1 - self.y;
        if (dx * dx + dy * dy).sqrt() < 2.0 || tick.is_multiple_of(120) {
            self.target = random_target(w, h, tick, self.x, self.y);
        }
        let want = (self.target.1 - self.y).atan2(self.target.0 - self.x);
        // steer gently toward want
        let mut diff = want - self.dir;
        while diff > std::f32::consts::PI {
            diff -= std::f32::consts::TAU;
        }
        while diff < -std::f32::consts::PI {
            diff += std::f32::consts::TAU;
        }
        let turn = diff.clamp(-0.35, 0.35);
        self.dir += turn * 0.5;

        // slight wander
        self.wag = !self.wag;

        let (ddx, ddy) = dir_delta(self.dir);
        let step = 0.35 * self.speed * global_speed;
        self.x += ddx as f32 * step;
        self.y += ddy as f32 * step;

        // bounce
        let wf = w.saturating_sub(1) as f32;
        let hf = h.saturating_sub(1) as f32;
        if self.x <= 0.0 {
            self.x = 0.0;
            self.dir = std::f32::consts::PI - self.dir;
        } else if self.x >= wf {
            self.x = wf;
            self.dir = std::f32::consts::PI - self.dir;
        }
        if self.y <= 0.0 {
            self.y = 0.0;
            self.dir = -self.dir;
        } else if self.y >= hf {
            self.y = hf;
            self.dir = -self.dir;
        }
    }

    fn cell(&self) -> (u16, u16) {
        (self.x.round() as u16, self.y.round() as u16)
    }
}

fn random_target(w: u16, h: u16, tick: u64, cx: f32, cy: f32) -> (f32, f32) {
    let mut seed = tick
        .wrapping_mul(6364136223846793005)
        .wrapping_add(cx as u64)
        .wrapping_add((cy as u64) << 32);
    let mut next = || {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        seed
    };
    let tx = (next() % w.max(1) as u64) as f32;
    let ty = (next() % h.max(1) as u64) as f32;
    (tx, ty)
}

fn run(cli: Cli, mut cfg: Config) -> io::Result<()> {
    // precedence: CLI > config
    if let Some(f) = cli.fishes {
        cfg.fishes = f.max(1);
    }
    if let Some(s) = cli.speed {
        cfg.speed = s;
    }
    if let Some(f) = cli.fps {
        cfg.fps = f.clamp(1, 240);
    }
    if let Some(t) = cli.trail {
        cfg.trail = t;
    }
    if cli.no_trail {
        cfg.trail = 0;
    }

    let mut out = io::stdout();
    terminal::enable_raw_mode()?;
    execute!(
        out,
        terminal::EnterAlternateScreen,
        terminal::Clear(ClearType::All),
        cursor::Hide
    )?;

    let result = game_loop(&mut out, cli, &mut cfg);

    execute!(
        out,
        cursor::Show,
        ResetColor,
        terminal::LeaveAlternateScreen
    )?;
    terminal::disable_raw_mode()?;
    result
}

fn game_loop(out: &mut io::Stdout, cli: Cli, cfg: &mut Config) -> io::Result<()> {
    let (mut w, mut h) = terminal::size()?;
    let global_color = cli.color.as_deref().map(parse_color);
    let mut palette: Vec<Color> = match &global_color {
        Some(c) => vec![*c],
        None => cfg.colors.iter().map(|s| parse_color(s)).collect(),
    };
    if palette.is_empty() {
        palette.push(Color::Cyan);
    }

    let spawn_seed = Instant::now().elapsed().as_nanos() as u64 ^ std::process::id() as u64;
    let mut fishes: Vec<Fish> = (0..cfg.fishes)
        .map(|i| Fish::new(w, h, 1.0, &palette, spawn_seed.wrapping_add(i as u64 + 1)))
        .collect();

    let mut global_speed = cfg.speed;
    let mut tick: u64 = 0;
    let mut last = Instant::now();
    let mut last_cfg_mtime = cfg_mtime();
    let mut buffer: Vec<(u16, u16, Color, char)> = Vec::new();
    let mut grid: HashMap<(u16, u16), (Color, char)> = HashMap::new();

    loop {
        // events
        let frame = Duration::from_secs_f32(1.0 / cfg.fps as f32);
        let timeout = frame.saturating_sub(last.elapsed());
        if event::poll(timeout)? {
            loop {
                match event::read()? {
                    Event::Key(k) => {
                        if k.modifiers.contains(KeyModifiers::CONTROL)
                            && matches!(k.code, KeyCode::Char('c'))
                        {
                            return Ok(());
                        }
                        match k.code {
                            KeyCode::Char('q') | KeyCode::Esc => return Ok(()),
                            KeyCode::Char('+') | KeyCode::Char('=') => {
                                global_speed = (global_speed + 0.2).min(10.0);
                            }
                            KeyCode::Char('-') | KeyCode::Char('_') => {
                                global_speed = (global_speed - 0.2).max(0.1);
                            }
                            KeyCode::Char('a') => {
                                let seed = Instant::now().elapsed().as_nanos() as u64
                                    ^ (tick.wrapping_mul(2654435761));
                                let f = Fish::new(w, h, 1.0, &palette, seed | 1);
                                fishes.push(f);
                            }
                            _ => {}
                        }
                    }
                    Event::Resize(nw, nh) => {
                        w = nw;
                        h = nh;
                        for f in fishes.iter_mut() {
                            f.x = f.x.min(w.saturating_sub(1) as f32);
                            f.y = f.y.min(h.saturating_sub(1) as f32);
                        }
                    }
                    _ => {}
                }
                if !event::poll(Duration::from_millis(0))? {
                    break;
                }
            }
        }

        // hot reload config
        let now_mtime = cfg_mtime();
        if now_mtime != last_cfg_mtime {
            last_cfg_mtime = now_mtime;
            let (newcfg, _) = load_config();
            cfg.colors = newcfg.colors;
            cfg.trail = newcfg.trail;
            cfg.glyphs = newcfg.glyphs;
            if global_color.is_none() {
                palette = cfg.colors.iter().map(|s| parse_color(s)).collect();
                if palette.is_empty() {
                    palette.push(Color::Cyan);
                }
            }
        }

        if last.elapsed() >= frame {
            last = Instant::now();
            tick += 1;

            // clear grid each frame
            grid.clear();

            for f in fishes.iter_mut() {
                f.step(w, h, tick, global_speed);
                let (cx, cy) = f.cell();
                if cfg.trail > 0 {
                    f.trail.push((cx, cy));
                    while f.trail.len() > cfg.trail {
                        f.trail.remove(0);
                    }
                } else {
                    f.trail.clear();
                }
                // trail dimming
                let n = f.trail.len();
                for (i, &(tx, ty)) in f.trail.iter().enumerate() {
                    if i + 1 == n {
                        continue;
                    }
                    let depth = (n - i) as f32 / n as f32;
                    let g = if depth > 0.66 {
                        '.'
                    } else if depth > 0.33 {
                        '\''
                    } else {
                        ' '
                    };
                    let c = dim(f.color, depth);
                    if g != ' ' {
                        grid.insert((tx, ty), (c, g));
                    }
                }
                // body glyph
                let ch = glyph_for(f.dir, &cfg.glyphs);
                grid.insert((cx, cy), (f.color, ch));
            }

            // render diff
            buffer.clear();
            for (&(x, y), &(color, ch)) in grid.iter() {
                if x < w && y < h {
                    buffer.push((x, y, color, ch));
                }
            }

            queue!(out, terminal::Clear(ClearType::All))?;
            let mut cur_color = Color::Reset;
            for &(x, y, color, ch) in buffer.iter() {
                if color != cur_color {
                    queue!(out, SetForegroundColor(color))?;
                    cur_color = color;
                }
                queue!(out, cursor::MoveTo(x, y), Print(ch))?;
            }
            queue!(out, ResetColor)?;
            out.flush()?;
        }
    }
}

fn dim(c: Color, factor: f32) -> Color {
    match c {
        Color::Rgb { r, g, b } => Color::Rgb {
            r: (r as f32 * factor) as u8,
            g: (g as f32 * factor) as u8,
            b: (b as f32 * factor) as u8,
        },
        other => other,
    }
}

fn cfg_mtime() -> Option<SystemTime> {
    config_path().and_then(|p| fs::metadata(&p).and_then(|m| m.modified()).ok())
}

fn main() -> io::Result<()> {
    let cli = Cli::parse();
    let (cfg, _) = load_config();
    run(cli, cfg)
}
