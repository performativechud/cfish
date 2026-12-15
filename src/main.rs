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

struct Rng(u64);

impl Rng {
    fn new(seed: u64) -> Self {
        Rng(seed | 1)
    }
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }
}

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
    /// Disable color (plain monochrome)
    #[arg(long = "no-color")]
    no_color: bool,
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
        let mut rng = Rng::new(
            seed.wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407),
        );
        let r = rng.next() as usize;
        let x = (r % w.max(1) as usize) as f32;
        let y = ((r >> 16) % h.max(1) as usize) as f32;
        let dir = ((r >> 8) % 32) as f32 / 32.0 * std::f32::consts::TAU;
        let color = colors
            .get((r >> 4) % colors.len().max(1))
            .copied()
            .unwrap_or(Color::Cyan);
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
        if (dx * dx + dy * dy).sqrt() < 2.0 {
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
    let seed = tick
        .wrapping_mul(6364136223846793005)
        .wrapping_add(cx as u64)
        .wrapping_add((cy as u64) << 32);
    let mut rng = Rng::new(seed);
    let tx = (rng.next() % w.max(1) as u64) as f32;
    let ty = (rng.next() % h.max(1) as u64) as f32;
    (tx, ty)
}

// precedence: CLI > config; also re-applied after hot reload so CLI flags stick
fn apply_overrides(cfg: &mut Config, cli: &Cli) {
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
}

fn run(cli: Cli, mut cfg: Config) -> io::Result<()> {
    apply_overrides(&mut cfg, &cli);

    let mut out = io::stdout();
    terminal::enable_raw_mode()?;
    execute!(
        out,
        terminal::EnterAlternateScreen,
        terminal::Clear(ClearType::All),
        cursor::Hide
    )?;

    let result = game_loop(&mut out, &cli, &mut cfg);

    execute!(
        out,
        cursor::Show,
        ResetColor,
        terminal::LeaveAlternateScreen
    )?;
    terminal::disable_raw_mode()?;
    result
}

fn game_loop(out: &mut io::Stdout, cli: &Cli, cfg: &mut Config) -> io::Result<()> {
    let (mut w, mut h) = terminal::size()?;
    let global_color = cli
        .color
        .as_deref()
        .map(parse_color)
        .or(cli.no_color.then_some(Color::Reset));
    let mut palette: Vec<Color> = match &global_color {
        Some(c) => vec![*c],
        None => cfg.colors.iter().map(|s| parse_color(s)).collect(),
    };
    if palette.is_empty() {
        palette.push(Color::Cyan);
    }

    let spawn_seed = SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_nanos() as u64)
        .unwrap_or(0)
        ^ std::process::id() as u64;
    let mut fishes: Vec<Fish> = (0..cfg.fishes)
        .map(|i| Fish::new(w, h, 1.0, &palette, spawn_seed.wrapping_add(i as u64 + 1)))
        .collect();

    let mut global_speed = cfg.speed;
    let mut tick: u64 = 0;
    let mut paused = false;
    let mut last = Instant::now();
    let mut last_cfg_mtime = cfg_mtime();
    // previous frame's cells, so we only redraw what changed
    let mut prev: HashMap<(u16, u16), (Color, char)> = HashMap::new();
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
                                let seed = SystemTime::now()
                                    .duration_since(SystemTime::UNIX_EPOCH)
                                    .map(|d| d.as_nanos() as u64)
                                    .unwrap_or(0)
                                    ^ tick.wrapping_mul(2654435761)
                                    ^ (fishes.len() as u64) << 16;
                                let f = Fish::new(w, h, 1.0, &palette, seed | 1);
                                fishes.push(f);
                            }
                            KeyCode::Char('r') => {
                                fishes.pop();
                            }
                            KeyCode::Char(' ') => {
                                paused = !paused;
                                if !paused {
                                    last = Instant::now();
                                }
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
            let (mut newcfg, _) = load_config();
            apply_overrides(&mut newcfg, cli);
            cfg.colors = newcfg.colors;
            cfg.trail = newcfg.trail;
            cfg.glyphs = newcfg.glyphs;
            cfg.fps = newcfg.fps;
            global_speed = newcfg.speed;
            while fishes.len() < newcfg.fishes {
                let seed = tick.wrapping_mul(2654435761) ^ (fishes.len() as u64) << 8;
                fishes.push(Fish::new(w, h, 1.0, &palette, seed | 1));
            }
            fishes.truncate(newcfg.fishes);
            if global_color.is_none() {
                palette = cfg.colors.iter().map(|s| parse_color(s)).collect();
                if palette.is_empty() {
                    palette.push(Color::Cyan);
                }
                for f in fishes.iter_mut() {
                    f.color = palette[(f.x as usize) % palette.len()];
                }
            }
        }

        if last.elapsed() >= frame && !paused {
            last = Instant::now();
            tick += 1;

            // clear grid each frame
            grid.clear();

            for f in fishes.iter_mut() {
                f.step(w, h, tick, global_speed);
                let (cx, cy) = f.cell();
                if cfg.trail > 0 {
                    f.trail.push((cx, cy));
                    if f.trail.len() > cfg.trail {
                        f.trail.drain(..f.trail.len() - cfg.trail);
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

            // render diff: clear cells that vanished, draw changed cells only
            for &(x, y) in prev.keys() {
                if x < w && y < h && !grid.contains_key(&(x, y)) {
                    queue!(out, cursor::MoveTo(x, y), Print(' '))?;
                }
            }
            // sort by color so SetForegroundColor fires once per color run
            let mut changed: Vec<((u16, u16), (Color, char))> = grid
                .iter()
                .filter_map(|(k, v)| {
                    let (x, y) = *k;
                    if x < w && y < h && prev.get(k) != Some(v) {
                        Some((*k, *v))
                    } else {
                        None
                    }
                })
                .collect();
            changed.sort_by_key(|&(_, (c, _))| color_key(c));
            let mut cur_color = Color::Reset;
            for &((x, y), (color, ch)) in changed.iter() {
                if color != cur_color {
                    queue!(out, SetForegroundColor(color))?;
                    cur_color = color;
                }
                queue!(out, cursor::MoveTo(x, y), Print(ch))?;
            }
            queue!(out, ResetColor)?;
            out.flush()?;
            std::mem::swap(&mut prev, &mut grid);
        }
    }
}

fn color_key(c: Color) -> u32 {
    match c {
        Color::Reset => 0,
        Color::Black => 1,
        Color::Red => 2,
        Color::Green => 3,
        Color::Yellow => 4,
        Color::Blue => 5,
        Color::Magenta => 6,
        Color::Cyan => 7,
        Color::White => 8,
        Color::Grey => 9,
        Color::Rgb { r, g, b } => 0x0100_0000 | ((r as u32) << 16) | ((g as u32) << 8) | b as u32,
        _ => 0x0200_0000,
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dir_delta_wraps_negative_and_positive() {
        use std::f32::consts::{PI, TAU};
        assert_eq!(dir_delta(0.0), (1, 0));
        assert_eq!(dir_delta(TAU), (1, 0));
        assert_eq!(dir_delta(-TAU), (1, 0));
        assert_eq!(dir_delta(PI), (-1, 0));
        assert_eq!(dir_delta(TAU / 4.0), (0, 1));
        assert_eq!(dir_delta(-TAU / 4.0), (0, -1));
    }

    #[test]
    fn glyph_for_uses_config_then_falls_back() {
        let glyphs: Vec<String> = [">", "\\", "v", "/", "<", "\\", "^", "/"]
            .iter()
            .map(|s| s.to_string())
            .collect();
        assert_eq!(glyph_for(0.0, &glyphs), '>');
        // empty config falls back to default heading glyphs
        assert_eq!(glyph_for(0.0, &[]), '>');
        assert_eq!(glyph_for(std::f32::consts::PI, &[]), '<');
    }

    #[test]
    fn parse_color_hex_and_named() {
        assert_eq!(
            parse_color("#89b4fa"),
            Color::Rgb {
                r: 0x89,
                g: 0xb4,
                b: 0xfa
            }
        );
        assert_eq!(parse_color("red"), Color::Red);
        assert_eq!(parse_color("CYAN"), Color::Cyan);
        // unknown falls back to cyan
        assert_eq!(parse_color("nope"), Color::Cyan);
        // short hex is not a valid hex color
        assert_eq!(parse_color("#abc"), Color::Cyan);
    }

    #[test]
    fn dim_scales_rgb_only() {
        assert_eq!(
            dim(
                Color::Rgb {
                    r: 100,
                    g: 50,
                    b: 0
                },
                0.5
            ),
            Color::Rgb { r: 50, g: 25, b: 0 }
        );
        assert_eq!(dim(Color::Red, 0.5), Color::Red);
    }

    #[test]
    fn rng_is_deterministic_and_nonzero() {
        let mut a = Rng::new(42);
        let mut b = Rng::new(42);
        assert_eq!(a.next(), b.next());
        assert_ne!(Rng::new(1).next(), Rng::new(2).next());
        assert_ne!(a.next(), 0);
    }

    #[test]
    fn raw_config_parses_partial() {
        let raw: RawConfig = toml::from_str("fps = 60\nspeed = 2.0\n").unwrap();
        assert_eq!(raw.fps, Some(60));
        assert_eq!(raw.speed, Some(2.0));
        assert_eq!(raw.fishes, None);
    }
}
