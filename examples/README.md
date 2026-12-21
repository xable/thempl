# thempl examples

These examples show how `thempl` combines cascading YAML variables with
Jinja2 templates. They are self-contained and write only to a temporary
directory.

## Layout

```
examples/
├── defaults.yaml                     # base variables shared by all renders
├── ignores.yaml                      # regex patterns for files to skip
├── variable_sets/
│   ├── dark.yaml                     # partial override: changes colors.bg
│   ├── light.yaml                    # light palette + use_bold: false
│   ├── nord.yaml                     # palette + font override
│   └── linux/
│       └── waybar.yaml               # nested set, listed as "linux/waybar"
└── templates/
    ├── .config/                      # hidden paths render like any other
    │   ├── kitty/
    │   │   └── kitty.conf            # include, nested vars, conditional
    │   ├── thempl-demo/
    │   │   └── colors.conf           # lookups, filter, computed variable
    │   └── waybar/
    │       └── style.css             # optional variable + loop over a list
    └── parts/
        └── _header.j2                # partial, skipped as standalone output
```

## Run it

Run these commands from the repository root:

```bash
mkdir -p /tmp/thempl-demo

# List available variable sets
cargo run --release -- -l \
  -t examples/templates -d /tmp/thempl-demo \
  -s examples/variable_sets -i examples/ignores.yaml
```

Output:

```
dark
light
linux/waybar
nord
```

Render the base variables plus the `dark` set:

```bash
cargo run --release -- \
  -t examples/templates -d /tmp/thempl-demo \
  -s examples/variable_sets -i examples/ignores.yaml \
  examples/defaults.yaml dark
```

This writes three files (the directory layout is preserved under the
destination):

```
/tmp/thempl-demo/.config/kitty/kitty.conf
/tmp/thempl-demo/.config/thempl-demo/colors.conf
/tmp/thempl-demo/.config/waybar/style.css
```

`parts/_header.j2` is not written on its own because `ignores.yaml` skips
files starting with `_`; it still appears inside `kitty.conf` via
`{% include "parts/_header.j2" %}`.

A few interesting lines from `colors.conf`:

```
primary_key = accent
primary_color = #89b4fa
n_primary = #89b4fa
font = JETBRAINSMONO NERD FONT
use_bold = yes
```

- `colors.primary` stores the key name `accent`, while
  `colors[colors.primary]` looks up the actual color.
- `n_primary` was computed in `defaults.yaml` as
  `"{{ colors[colors.primary] }}"`.
- `{{ font | upper }}` uses a built-in `minijinja` filter.
- `use_bold = yes` comes from the `{% if use_bold %}` block.

## Try other variable sets

```bash
# Light palette, and use_bold: false removes the bold_font line
cargo run --release -- \
  -t examples/templates -d /tmp/thempl-demo \
  -s examples/variable_sets -i examples/ignores.yaml \
  examples/defaults.yaml light

# Different palette and font
cargo run --release -- \
  -t examples/templates -d /tmp/thempl-demo \
  -s examples/variable_sets -i examples/ignores.yaml \
  examples/defaults.yaml nord
```

Variable sets only override the keys they contain, and nested mappings are
merged deeply. For example, `dark.yaml` changes only `colors.bg`;
`colors.fg`, `colors.accent`, `font`, `font_size`, and `use_bold` stay
inherited from `defaults.yaml`.

To see nested sets, optional variables, and a loop, combine the nested
`linux/waybar` set with a palette (CLI positional files are applied in order):

```bash
cargo run --release -- \
  -t examples/templates -d /tmp/thempl-demo \
  -s examples/variable_sets -i examples/ignores.yaml \
  examples/defaults.yaml dark linux/waybar
```

`waybar/style.css` now also contains one block per entry in
`waybar.modules`:

```css
#clock {
  margin: 0 6px;
}
/* ...and the same for #battery and #tray */
```

Without `linux/waybar` the `{% if waybar is defined %}` block is skipped.

## TUI

```bash
cargo run --release -- --tui \
  -t examples/templates -d /tmp/thempl-demo \
  -s examples/variable_sets -i examples/ignores.yaml \
  examples/defaults.yaml dark
```

`Space` activates or clears a variable set, `Tab` switches panes, and `R`
renders all templates with the current selection. The TUI allows at most one
active variable set at a time, so use the CLI when you want to combine
`dark` and `linux/waybar`.
