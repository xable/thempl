# thempl

A Jinja2 + YAML based config templater, with a TUI.

Inspired by [zenbu](https://github.com/metakirby5/zenbu).

## Features

- **Jinja2 templates** via `minijinja`: includes/extends, loops, conditionals,
  and built-in filters, with strict undefined variables and no autoescaping.
- **Cascading YAML variables**: `defaults.yaml` and any additional variable
  files or sets are deep-merged in order, with later files taking precedence.
- **Variable interpolation**: YAML values can reference other variables, e.g.
  `n_primary: "{{ colors[colors.primary] }}"`.
- **Dotfile-friendly**: template trees may contain hidden files and
  directories such as `.config/` or `.Xresources`.
- **Ignores**: `ignores.yaml` lists regex patterns for template and variable-set
  files to skip.
- **Diff and dry-run modes**: preview changes before writing, or render without
  touching the destination.
- **Interactive TUI**: browse variable sets, select at most one set, inspect
  per-template status and a live unified diff preview, and render all templates
  with `R`.

## Built with

| Component | Crate |
|---|---|
| Template engine | `minijinja` |
| YAML / JSON values | `serde_yaml`, `serde_json` |
| Diffing | `similar` |
| CLI | `clap` |
| TUI | `ratatui`, `crossterm` |
| Ignore patterns | `regex` |

## Installation

```bash
cargo build --release
# binary: target/release/thempl
```

Or install into Cargo's bin directory:

```bash
cargo install --path .
```

An Arch Linux `PKGBUILD` is also included.

## Quick start

Run from the repository root:

```bash
cargo build --release
mkdir -p /tmp/thempl-demo

# List available variable sets
target/release/thempl -l \
  -t examples/templates -d /tmp/thempl-demo \
  -s examples/variable_sets -i examples/ignores.yaml

# Render defaults.yaml + the light set into /tmp/thempl-demo
target/release/thempl \
  -t examples/templates -d /tmp/thempl-demo \
  -s examples/variable_sets -i examples/ignores.yaml \
  examples/defaults.yaml light

# Show a unified diff against the destination without writing
target/release/thempl --diff \
  -t examples/templates -d /tmp/thempl-demo \
  -s examples/variable_sets -i examples/ignores.yaml \
  examples/defaults.yaml light

# Dry run: render and report results without writing
target/release/thempl --dry \
  -t examples/templates -d /tmp/thempl-demo \
  -s examples/variable_sets -i examples/ignores.yaml \
  examples/defaults.yaml light

# Launch the interactive TUI with the dark set active
target/release/thempl --tui \
  -t examples/templates -d /tmp/thempl-demo \
  -s examples/variable_sets -i examples/ignores.yaml \
  examples/defaults.yaml dark
```

See [`examples/README.md`](examples/README.md) for a guided tour of the
example files and their expected output.

## Configuration

The default config root is `$XDG_CONFIG_HOME/thempl`, or `~/.config/thempl`
when `XDG_CONFIG_HOME` is unset or empty.

```
~/.config/thempl/
├── defaults.yaml         # base variables (loaded automatically if present)
├── ignores.yaml          # YAML list of regex patterns to skip files
├── variable_sets/        # optional variable sets
│   ├── dark.yaml
│   ├── light.yaml
│   └── linux/
│       └── waybar.yaml
└── templates/            # templates; directory layout is preserved in dest
    └── .config/
        └── ...
```

Default paths:

- Templates: `~/.config/thempl/templates`
- Destination: `$HOME`
- Variable sets: `~/.config/thempl/variable_sets`
- Ignores file: `~/.config/thempl/ignores.yaml`

### Variables

When rendering (CLI or TUI), variable files are applied in order:

1. `defaults.yaml` from the config root, if it exists (CLI render modes and TUI).
2. Positional `VARIABLE_FILES` in the order given.

Each positional entry is either a path to a YAML file or a variable set name.
A set name such as `light` or `linux/waybar` resolves to
`<var-set-dir>/<name>.yaml` when no file with that path exists.

Nested mappings are merged recursively; scalars and lists from later files
replace earlier ones. After merging, string values are rendered once against
the raw merged variables, so a variable can reference another variable (for
example `n_primary: "{{ colors[colors.primary] }}"`). Templates are then
rendered with the resulting values.

`ignores.yaml` is a YAML list of regular expressions, matched against file
names with start anchoring (like Python's `re.match`). Matching template files
and variable-set files are skipped. For example:

```yaml
- '^_.*'
- '^#.*#$'
- '^.*\.swp$'
```

## CLI

```
Usage: thempl [OPTIONS] [VARIABLE_FILES]...

Arguments:
  [VARIABLE_FILES]...  Additional variable files (paths or variable set names, in order)

Options:
  -l, --list                 List available variable sets and exit
  -t, --template-dir <DIR>   Template directory [default: ~/.config/thempl/templates]
  -d, --dest-dir <DIR>       Destination directory [default: $HOME]
  -s, --var-set-dir <DIR>    Variable set directory [default: ~/.config/thempl/variable_sets]
  -i, --ignores-file <FILE>  Ignores file, YAML list of regexes [default: ~/.config/thempl/ignores.yaml]
      --diff                 Show diff between rendered templates and destination files
      --dry                  Do a dry run
      --tui                  Launch the interactive TUI
  -h, --help                 Print help
  -V, --version              Print version
```

`--diff` prints a colored unified diff to stdout without writing files.
`--dry` renders and reports which files would be written but does not write
them. Without either flag, templates are rendered and written to the
destination directory in the normal way.

## TUI

Launch with `thempl --tui [OPTIONS] [VARIABLE_FILES]...`.

The interface has three panes and a log:

- **Variable sets** — single-selection list with `[x]` markers. `Space`
  selects a set; pressing `Space` on the active set clears the selection.
  Selecting another set replaces the previous one, so at most one set is
  active at a time. Base variable files remain pinned. If several sets are
  passed on the command line, the last one is active initially.
- **Templates** — per-template status: `=` unchanged, `~` modified, `+` new
  file, `!` render error. `R` renders and writes all templates using the
  current variable selection.
- **Preview** — live unified diff for the selected template (`+` green, `-`
  red, bold headers, yellow notice when the destination file does not exist).
  Render errors show the Jinja error message.
- **Log** — set activation, reload/render results, warnings, and errors.

| Key | Action |
|---|---|
| `Tab` / `Shift-Tab` | Cycle focus between panes |
| `↑`/`↓` or `k`/`j` | Move selection, or scroll the preview when it is focused |
| `PgUp` / `PgDn` | Scroll the preview by 10 lines |
| `Home` / `End` | Jump to top/end of the preview (when Preview is focused) |
| `Space` | Select or clear a variable set (Variable sets pane) |
| `R` | Render and write all templates with the current selection |
| `r` | Reload variable sets, variables, and templates |
| `q` / `Ctrl-C` | Quit |

## Limitations

- No custom filters (`filters.py` from zenbu).
- `--diff` prints ANSI colors directly to stdout with no pager.
- No shell completion.
- The TUI has no mouse support or in-place variable editing; edit YAML files
  and press `r` to reload, then `R` to render.

## Tests

```bash
cargo test
```

Tests cover deep merging of YAML mappings, diffing of new/modified/unchanged
files, hidden-directory templates, the full render/include/write/refresh flow,
and TUI text sanitization.

## License

MIT — see [LICENSE](LICENSE).
