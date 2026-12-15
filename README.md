# cfish

ASCII fish roaming your terminal. A tiny cmatrix / pipes.sh cousin.

```
cfish           # one fish
cfish -f 5      # school of five
```

## Install

```
# from crates.io
cargo install cfish

# or from source
cargo build --release
# binary at target/release/cfish
cargo install --path .
```

## Usage

```
cfish [OPTIONS]

Options:
  -f, --fishes <FISHES>  Number of fishes
      --speed <SPEED>    Global speed multiplier
      --fps <FPS>        Render frames per second
      --trail <TRAIL>    Trail length in ticks
      --no-trail         Disable trails
      --color <COLOR>    Override color for all fishes (hex like #89b4fa or name)
      --no-color     Disable color (plain monochrome)
  -h, --help             Print help
  -V, --version          Print version
```

## Keys

| Key       | Action              |
|-----------|---------------------|
| `q` / Esc | quit                |
| `Ctrl-C`  | quit                |
| `+` / `=` | speed up (all)      |
| `-` / `_` | slow down (all)     |
| `a`       | add a fish          |
| `r`       | remove a fish       |
| `space`   | pause / resume      |

## Config

TOML at `$XDG_CONFIG_HOME/cfish/config.toml` (fallback `~/.config/cfish/config.toml`).

See `config.example.toml`. Precedence: **CLI > config > defaults**.

Edit + save while running to hot-reload `colors`, `trail`, `glyphs`, `fishes`, and
`fps` live. `speed` is controlled with `+`/`-` at runtime. Handy for syncing with
matugen on wallpaper change:

```toml
colors = ["{{colors.primary.default.hex}}", "{{colors.secondary.default.hex}}"]
```

## How it works

Each fish steers toward random waypoints with gentle turning, heading quantized
to 8 directions, and bounces off screen edges. Body glyph flips with heading;
tail fades over a configurable trail.
