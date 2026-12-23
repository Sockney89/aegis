# GUI

`stdlib/gui.aegis` is a headless-first, immediate-mode GUI toolkit: a pixel
canvas, a bitmap font, image encoders and an ASCII preview. It opens no window
on its own - the same canvas is what a platform backend will present later, so
a UI can be drawn and tested with no display at all.

```aegis
let gui = Gui {}
let c = gui.canvas(320, 200)
c.fill_rect(0, 0, 320, 200, gui.rgb(30, 30, 46))
c.text(8, 8, "Hello, Aegis", gui.rgb(255, 255, 255))
match c.save_png("frame.png") {
    ok => { }
    err(e) => println(e)
}
println(c.ascii(40))
c.free()
```

## Gui

| Method | Returns | Notes |
| --- | --- | --- |
| `canvas(w, h)` | `Canvas` | a `w` x `h` transparent canvas |
| `rgb(r, g, b)` | `Int` | opaque color (components 0-255) |
| `rgba(r, g, b, a)` | `Int` | color packed as `0xRRGGBBAA` |
| `click(x, y)` | `Event` | a mouse click at `(x, y)` |
| `mouse_move(x, y)` | `Event` | a mouse move without a click |
| `scroll(dy)` | `Event` | a wheel scroll by `dy` lines (positive = up) |
| `key(name)` | `Event` | a key press by name (`"enter"`, `"tab"`, `"a"`) |
| `typed(text)` | `Event` | typed text |

`Event` carries `kind` (`"click"`, `"move"`, `"key"`, `"text"`, `"scroll"`),
`x`, `y`, `key`, `text` and `delta`. The window backends produce exactly these
values; headless runs feed them from a scenario.

## Canvas

The canvas handle is owned - call `free()` when done. Colors are
`0xRRGGBBAA` ints.

| Method | Returns | Notes |
| --- | --- | --- |
| `fill_rect(x, y, w, h, color)` | `Empty` | clipped to the canvas and the active clip |
| `rect_outline(x, y, w, h, color)` | `Empty` | one-pixel outline |
| `line(x0, y0, x1, y1, color)` | `Empty` | Bresenham |
| `set(x, y, color)` | `Empty` | one pixel (out of bounds is a no-op) |
| `get(x, y)` | `Int` | pixel color, `0` out of bounds |
| `clip_push(x, y, w, h)` / `clip_pop()` | `Empty` | restrict drawing to a rect (nested, 8 deep) |
| `hash()` | `Int` | FNV-1a fingerprint of the pixels |
| `bytes()` | `Str` | raw RGBA bytes |
| `width()` / `height()` | `Int` | canvas size |
| `ascii(cols)` | `Str` | coarse luminance preview for text-only callers |
| `save_bmp(path)` | `Result[Empty, Str]` | 24-bit BMP |
| `save_png(path)` | `Result[Empty, Str]` | RGBA PNG (stored deflate blocks, no compression dependency) |
| `free()` | `Empty` | release the pixel buffer |

## Text

5x7 glyphs in a 6x8 cell. Lowercase maps to uppercase for now; characters
outside the font render as `?`.

| Method | Returns | Notes |
| --- | --- | --- |
| `text(x, y, s, color)` | `Empty` | draw `s` |
| `text_scaled(x, y, s, color, scale)` | `Empty` | draw `s` with `scale`x blocks (titles) |
| `text_width(s)` | `Int` | pixel width (`6` per character) |
| `text_width_scaled(s, scale)` | `Int` | pixel width at `scale` |
| `glyph(c)` | `Str` | 7 rows of 5 characters, '/' separated |
| `glyph_at(x, y, c, color)` | `Empty` | draw one character |
| `font_data()` | `Str` | the whole font, 41 characters per glyph |

## Encoding helpers

The image encoders are built from these; they are public so a caller can
compose its own formats.

| Method | Returns | Notes |
| --- | --- | --- |
| `append_bytes(buf, s)` | `Empty` | binary-safe append (`StrBuf.append` stops at a NUL) |
| `write_bytes(path, data)` | `Result[Empty, Str]` | create/truncate and write |
| `png_chunk(buf, kind, data)` | `Empty` | length + type + data + CRC |
| `put_u16(buf, v)` / `put_u32(buf, v)` | `Empty` | big-endian |
| `put_le16(buf, v)` / `put_le32(buf, v)` | `Empty` | little-endian |
| `adler32(s)` | `Int` | zlib checksum |
| `crc32(s)` | `Int` | PNG chunk checksum |

Buffers passed to these helpers must already have a valid handle (append once
directly before handing the buffer to a helper): a `StrBuf` lazily creates its
buffer inside the callee's copy otherwise.

## Widgets

`gui_widgets.aegis` adds immediate-mode widgets over a canvas. Each widget
draws itself and records an `Element`; `Ui.end()` returns the frame report as
JSON (`{"elements":[...], "warnings":[...], "hash":N}`).

```aegis
let mut ui = Widgets { }.ui(canvas)
ui.begin()
ui.handle(Gui { }.click(20, 20))
if ui.button("submit", "Submit", 10, 10, 80, 24) {
    println("pressed")
}
let report = ui.end()
```

| Method | Returns | Notes |
| --- | --- | --- |
| `Widgets.ui(canvas)` | `Ui` | a widget context on `canvas` |
| `Ui.handle(ev)` | `Empty` | apply one input event to this frame |
| `Ui.begin()` | `Empty` | start a frame: empty the report, reset per-frame input |
| `Ui.end()` | `Str` | finish the frame: the element report as JSON |
| `Ui.button(id, label, x, y, w, h, enabled)` | `Bool` | true on the frame it is clicked |
| `Ui.checkbox(id, label, x, y, checked, enabled)` | `Bool` | the (possibly toggled) state |
| `Ui.slider(id, x, y, w, value, lo, hi, enabled)` | `Int` | the (possibly updated, clamped) value |
| `Ui.text_field(id, x, y, w, value, enabled)` | `Str` | the edited text: click focuses, typing appends, backspace deletes, enter unfocuses |
| `Ui.progress(id, x, y, w, value, max)` | `Empty` | filled bar, value clamped to `[0, max]` |
| `Ui.toggle(id, label, x, y, active, enabled)` | `Bool` | on/off switch, the new state |
| `Ui.radio(id, label, x, y, selected, enabled)` | `Bool` | true when clicked (the caller owns the group) |
| `Ui.separator(id, x, y, w)` | `Empty` | horizontal rule |
| `Ui.list_item(id, label, x, y, w, h, selected, enabled)` | `Bool` | selectable row, true when clicked |
| `Ui.scroll_begin(id, x, y, w, h, content_h, offset)` | `Scroll` | clipped viewport; wheel scrolls while hovered, offset is clamped |
| `Ui.scroll_end(sc)` | `Empty` | restore the clip, frame the viewport and draw the scrollbar |
| `Scroll.y_of(cy)` | `Int` | the screen y for content at `cy` (applies the offset) |
| `Ui.dropdown(id, x, y, w, items, selected, enabled)` | `Int` | the selected index; opens/closes on click, arrows + enter while open |
| `Ui.text_area(id, x, y, w, h, text, cursor, enabled)` | `TextArea` | multi-line editor state (`text`, `cursor`) |
| `Ui.label(id, text, x, y)` | `Empty` | static text element |
| `Ui.heading(id, text, x, y)` | `Empty` | 2x scaled title |
| `Ui.hint(id, text, x, y)` | `Empty` | muted secondary line |
| `Ui.panel(id, x, y, w, h)` | `Empty` | filled, outlined container |
| `Ui.hit(x, y, w, h)` | `Bool` | the mouse is inside the rect |
| `Ui.hover_state(hovered)` | `Str` | `"hover"` or `"normal"` |
| `Ui.push(el)` | `Empty` | record an element and check layout warnings |
| `Ui.find(id)` | `Str` | the element report for `id`, or `""` |
| `Ui.element(id)` | `Element` | typed view of the element (empty `Element` when absent) |
| `Ui.field(rep, key)` | `Str` | one field of a serialized element |
| `Ui.field_int(rep, key)` | `Int` | an integer field (`0` when absent) |
| `Ui.element_json(el)` | `Str` | serialize one element |
| `Ui.a11y_tree()` | `Str` | the frame as accessibility outline lines |
| `Ui.announce(msg)` | `Empty` | queue a screen-reader message (focus, activation, expansion) |
| `Ui.announcements_text()` | `Str` | this frame's messages, joined |

`Element` carries `id`, `kind`, `x`, `y`, `w`, `h`, `label`, `value`,
`status` (`normal` / `hover` / `active` / `focused` / `open` / `disabled`) and
the accessibility view normalized by `push`: `role` (the semantic role -
`textbox` for text fields and areas, `option` for list rows and dropdown items,
`switch` for toggles, otherwise the kind), `name` (the accessible name: the
label, else the id) and `states` (comma-separated `disabled`, `focused`,
`expanded`, `checked`, `selected`). `Ui.a11y_tree()` renders the frame as
`role "name" ="value" [states]` lines - a screen-reader-style outline that can
be gated as a text golden. Layout warnings cover zero-size elements, elements
outside the canvas and duplicate ids. The element list is kept as serialized
strings (a struct in a boxed slot is not safe today).

Every interactive widget takes a final `enabled: Bool`: when false it is dimmed, never reacts, and reports status `disabled`.

Keyboard: `tab` moves focus through every interactive widget in draw order, wrapping at the end. `enter` or `space` activates the focused widget (button, checkbox, toggle, radio, list row, dropdown) - and `space` still types a space into a focused text field. Left/right adjust a focused slider by a tenth of its range. `enter` leaves a text field or text area; `escape` closes a dropdown. Arrow keys move a text-area cursor and navigate an open dropdown. The focused non-text widget is ringed in the accent color.

`Theme` is the palette every widget reads - app-wide theming is one call:

| Method | Returns | Notes |
| --- | --- | --- |
| `Widgets.ui_with(canvas, theme)` | `Ui` | a widget context with an explicit palette |
| `Ui.set_theme(theme)` | `Empty` | swap the palette (it persists across frames) |
| `Theme.dark()` / `Theme.light()` / `Theme.high_contrast()` | `Theme` | the built-in presets |
| `Theme.blend(a, b, pct)` | `Int` | per-channel blend of two colors (0-100) |
| `Theme.contrast(a, b)` | `Int` | WCAG contrast ratio x100 (white on black is 2100; AA body text is 450) |

`Theme` fields are `bg`, `fg`, `muted`, `button`, `button_hover`,
`button_active`, `accent`, `border`, `track`, `danger` (colors, `0xRRGGBBAA`),
plus `pad`, `row_h` and `min_target` (metrics). An app can construct its own
literal, e.g. `Theme { bg: 0, fg: 4294967295, ... }`, or start from a preset and
override fields. Small widgets (checkbox, radio, slider) extend their hit area
to `min_target` pixels, so a click just outside their pixels still lands.

## Layout

A stacking cursor for placing widgets without manual coordinates.

| Method | Returns | Notes |
| --- | --- | --- |
| `Layouts.column(x, y, w, gap)` | `Layout` | vertical stack at `(x, y)`, children `w` wide |
| `Layouts.row(x, y, h, gap)` | `Layout` | horizontal row at `(x, y)`, children `h` tall |
| `Layout.next(size)` | `Rect` | the next slot (`size` tall in a column, wide in a row), advancing the cursor |
| `Layout.space(size)` | `Empty` | advance the cursor without producing a slot |

`Rect` carries `x`, `y`, `w`, `h` and has helpers for composing slots:

| Method | Returns | Notes |
| --- | --- | --- |
| `Rect.of(x, y, w, h)` | `Rect` | a rect from its parts |
| `Rect.inset(n)` | `Rect` | shrunk by `n` on every side |
| `Rect.right(w)` | `Rect` | the rightmost `w` columns |
| `Rect.below(h)` | `Rect` | a `h`-tall strip directly below |
| `Rect.slice_y(h)` | `Rect` | the top `h` rows (a list slice) |

Widgets that take a rect have `_r` companions (`button_r`, `checkbox_r`,
`slider_r`, `text_field_r`, `label_r`, `panel_r`, `list_item_r`), so a layout
drives them directly:

```aegis
let mut col = Layouts { }.column(10, 10, 160, 4)
if ui.button_r("ok", "OK", col.next(24), true) { }
ui.label_r("title", "Hello", col.next(7))
```

## Scenarios

`gui_scenario.aegis` scripts UI interaction and golden checks. A script is
plain lines:

```
# drive the form
move 20 20
expect submit status hover
click 20 20
expect submit status active
missing nope
snapshot frame1
key enter
frame after-enter
```

| Method | Returns | Notes |
| --- | --- | --- |
| `Scenario.parse(script)` | `List[Str]` | normalized lines (trimmed, comments and blanks dropped) |
| `Scenario.step(line)` | `Step` | tokenized command: `kind`, `x`, `y`, `id`, `key`, `value`, `name`, `delta` |
| `Scenario.is_input(step)` | `Bool` | `click`, `move`, `text` or `key` |
| `Scenario.event(step)` | `Event` | the input event for a step (empty event otherwise) |
| `Scenario.int_of(s, fallback)` | `Int` | parse a token, else `fallback` |
| `Scenario.rest(parts, from)` | `Str` | tokens from `from` on, rejoined |
| `Scenario.transcript()` | `Transcript` | a fresh transcript |
| `Checker.expect_element(ui, id, key, want)` | `Bool` | element exists and `key` equals `want` (quoted or scalar) |
| `Checker.missing(ui, id)` | `Bool` | no such element |
| `Transcript.record(good, what)` | `Empty` | one PASS/FAIL line |
| `Transcript.all_passed()` | `Bool` | no failures |
| `Transcript.text()` | `Str` | all lines plus `N passed, M failed` |
| `Golden.check(path, actual)` | `Result[Empty, Str]` | compare (whitespace-insensitive) with a committed file |
| `Golden.update(path, actual)` | `Result[Empty, Str]` | write the new golden |
| `Frames.new(dir, updating)` | `Frames` | a frame log; `updating` also writes the PNGs |
| `Frames.capture(name, canvas)` | `Empty` | record `frame <name> <hash>` (and `<dir>/<name>.png` while updating) |
| `Frames.text()` | `Str` | the recorded frames, one per line |
| `Frames.check()` | `Result[Empty, Str]` | compare with `<dir>/frames.txt` (the got text is in the error) |
| `Frames.update()` | `Result[Empty, Str]` | write `<dir>/frames.txt` |

The caller owns the loop: it applies `move`/`click`/`text`/`key` steps to a `Ui`
(redrawing its screen) and feeds `expect`/`missing`/`snapshot` to a `Checker`
and `Transcript`. An unknown command is a `bad` step, which a transcript
records as a failure. Steps are kept as text because a struct stored in a
container slot is not safe today; `Scenario.step` returns a `Step` in the
caller's frame instead.

`Frames` is the app-level golden workflow: drive a real app with a script,
capture a hash per `frame <name>` step, and gate the whole run against one
committed text file. With `AEGIS_UPDATE_GOLDEN=1` the PNGs and `frames.txt` are
rewritten for inspection - e.g. `tests/e2e/gui_app_golden_suite.aegis`, whose
goldens live in `tests/gui/golden/app/`.

Announcements are the live-region channel: widgets queue what just changed
("focused name", "pressed OK", "expanded", "green selected") and
`Ui.end()` includes them as the report's `announcements` array, so a test can
assert them today and a screen-reader bridge can consume them later.

## Window backend

`gui_window.aegis` opens a real window and presents canvases. The Aegis API is
the same on every platform; the runtime implements it per host (Win32 and X11
today). On a platform without a backend `is_open()` is false, so an app can
fall back to headless output.

| Method | Returns | Notes |
| --- | --- | --- |
| `Screens.open(title, w, h)` | `Window` | open the platform window |
| `Window.is_open()` | `Bool` | false when the host has no backend |
| `Window.present(c)` | `Empty` | blit a canvas into the window |
| `Window.poll(timeout_ms)` | `Str` | next event kind (`quit`, `click`, `move`, `key`, `text`, `scroll`) or `""` |
| `Window.event_x()` / `Window.event_y()` | `Int` | pointer position of the last event |
| `Window.event_delta()` | `Int` | wheel delta of the last scroll event (positive = up) |
| `Window.event_key()` | `Str` | key name of the last key event |
| `Window.event_text()` | `Str` | typed text of the last text event |
| `Window.close()` | `Empty` | destroy the window |

`examples/gui_demo.aegis` is a small interactive demo (move/click, optional
frame cap for smoke runs). Windows are single-threaded: open, poll and present
from the main thread.
