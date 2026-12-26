# Sonkore's own interface engine

[← Back](building.md)

Sonkore's interface is designed in `crates/app/ui/*.ui`, compiled by
`crates/gui-build` and drawn by an engine of its own, `crates/gui`.

## How it works

1. **While building**, `crates/gui-build` reads the design and writes `ui.bin`,
   a list of 32-bit words with the elements, their properties and their code,
   plus the pictures and fonts, and `ui.rs`, what the app sees of it.
2. **While running**, `crates/gui` reads that file. `defs.rs` says what each
   word means and is shared by both.

### The compiler

It takes less than a second and has no dependencies. A mistake in the design
stops the build with its file, line and column.

| Step | What it does |
|---|---|
| `lex`, `parse` | The files, as elements and expressions |
| `design`, `expand` | Imports, and every component unfolded into the elements it is made of |
| `resolve` (`types`, `ir`, `po`) | What each name is, the type of each expression, the translated texts |
| `lower` | Sizes and places, layouts, `visible`, `clip`, `opacity`… as plain properties |
| `simplify` | Takes away what never changes, what only repeats something else and what nobody uses |
| `encode`, `api` | Writes `ui.bin` and `ui.rs` |

### The engine

| Part | What it does |
|---|---|
| `graph`, `eval`, `anim`, `timer` | Properties that know what they depend on, the design's code, animations and timers |
| `tree`, `model`, `layout`, `items` | Windows, popups and rows; where each element goes |
| `paint`, `draw`, `text`, `path`, `image` | What changed since the last frame, and its pixels |
| `pointer`, `scroll` | Mouse, wheel and touch: who hears them, and what moves |
| `input`, `field` | Keyboard and focus, texts that are written |
| `host` | The windows on the desktop (winit, softbuffer), clipboard, screen reader (AccessKit) |
| `platform` | The same windows without a screen, for the pictures of the tests |

Each frame: `graph::advance` (time), the timers, the change handlers, and
`Window::prepare`, which gives the areas that changed; `Window::paint` paints
only those.

## What a design can have

```
export component Greeting is Box {
    given <string> name;          // from outside
    shown <bool> hot: area.under-mouse;   // to the outside
    own <int> times;              // nobody else sees it; `shared`: both ways
    roundness: 8px;
    background: root.hot ? #333 : #222;
    animate background { duration: 120ms; }
    area := Touch { clicked => { root.times += 1; } }
    Text { text: @say("Greeting" => "Hello {}", root.name); color: white; }
}
```

- **Elements:** `Box`, `Text`, `Image`, `Path` (with `PathStart`, `PathLine`
  and `PathArc`), `Touch` (mouse and fingers), `Keys` (keyboard), `Input` (a
  text that is written), `Mover` (its content moves), `Window`, `Popup`,
  `Timer`, `Down` and `Across` (one thing after another). Anything else
  (buttons, lists, scroll bars) is a component of the design. `types.rs` has
  every property of each one.
- **`LongList`:** a component with this name that is a `Mover`. Of a `for`
  right inside it only the rows in sight exist, one under another, so a list
  can have any length.
- **Components** with properties, callbacks, functions, `@inside`, `for`,
  `if`, `animate`, `changed`, `init` and properties that are one (`<->`);
  **globals** and **structures**, which the app sees when they are exported.
- **Texts** are translated with `@say("Context" => "Text {}", value)`, from the
  `.po` files of `i18n`. Pictures are `@picture("file")`, and gradients
  `@linear(angle, color place, …)` and `@radial(circle radius at x y, …)`.
- **Animations** have a `duration` and a `curve`: `even`, or `slowing` towards
  the end.
- **Not there**, and an error: grids, plurals in `@say`, a text, a field or a
  window without its colors, and a size in percent of what a layout places.

### Sizes and places nobody says

- A text and a picture are as big as they need; anything else, as what is
  around it. Without a place, it goes in the middle.
- Everything asks for some room: the least, the wanted and the most it can
  have, and how it shares what is left (`grow-across`, `grow-down`). An element
  asks for what it says, or else for enough for what is inside.
- `Down` and `Across` give each thing what it wants. What is left over, or
  what is missing, goes first to those that grow, by their weight, and then to
  the others alike, always within the least and the most of each one. With an
  `align` other than `stretch`, what is left over stays empty.
- `opacity`, `visible` and `clip` count for an element and all that is inside.

## How it is checked

By comparison: a change is compared with the build from before, with
`tools/gui-tour.py` for views and `tools/gui-film.py` for animations frame by
frame; and the window scenarios (`tools/ui-live.py`) run on every check. Both
crates have tests of their own.

## Worth knowing

- A letter being composed (accents, input methods) does not widen its field
  until it is written.
- Redoing leaves the caret after what was redone.
- A screen reader is not told of pictures, which have no name to say.
- A partial repaint paints exactly what a whole one would.
