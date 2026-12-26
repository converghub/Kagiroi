"""GTK 4 for the small programs of the shelf.

The image has GTK and Python but nothing that joins them, so this does, with
`ctypes`: only what these programs use. It brings a font with Japanese too
(the image has none), and keeps what a program saves in the place that is its
own (`$HOME`).
"""
import ctypes as C
import json
import os
from pathlib import Path
import sys

HERE = Path(__file__).resolve().parent
HOME = Path(os.path.expanduser("~"))
os.environ.setdefault("FONTCONFIG_FILE", str(HERE / "fonts.conf"))

P = C.c_void_p
_TYPES = {"P": P, "S": C.c_char_p, "I": C.c_int, "U": C.c_uint, "D": C.c_double, "F": C.c_float,
          "L": C.c_long, "-": None}
# Library, then each function with its result and its arguments.
_USED = {
    "libgtk-4.so.1": """
gtk_init -
gtk_window_new P
gtk_window_set_title - P S
gtk_window_set_default_size - P I I
gtk_window_set_child - P P
gtk_window_set_titlebar - P P
gtk_window_present - P
gtk_header_bar_new P
gtk_header_bar_pack_start - P P
gtk_header_bar_pack_end - P P
gtk_box_new P I I
gtk_box_append - P P
gtk_box_remove - P P
gtk_grid_new P
gtk_grid_attach - P P I I I I
gtk_grid_set_row_spacing - P U
gtk_grid_set_column_spacing - P U
gtk_grid_set_row_homogeneous - P I
gtk_grid_set_column_homogeneous - P I
gtk_label_new P S
gtk_label_set_text - P S
gtk_label_set_xalign - P F
gtk_label_set_selectable - P I
gtk_label_set_ellipsize - P I
gtk_label_set_max_width_chars - P I
gtk_label_set_wrap - P I
gtk_label_set_wrap_mode - P I
gtk_label_set_lines - P I
gtk_label_set_justify - P I
gtk_flow_box_new P
gtk_flow_box_append - P P
gtk_flow_box_get_child_at_index P P I
gtk_flow_box_get_selected_children P P
gtk_flow_box_child_get_index I P
gtk_flow_box_select_child - P P
gtk_flow_box_set_activate_on_single_click - P I
gtk_flow_box_set_homogeneous - P I
gtk_flow_box_set_max_children_per_line - P U
gtk_flow_box_set_row_spacing - P U
gtk_flow_box_set_column_spacing - P U
gtk_picture_new P
gtk_picture_set_pixbuf - P P
gtk_picture_set_can_shrink - P I
gtk_picture_set_content_fit - P I
gtk_overlay_new P
gtk_overlay_set_child - P P
gtk_overlay_add_overlay - P P
gtk_button_new_with_label P S
gtk_button_set_label - P S
gtk_entry_new P
gtk_entry_set_placeholder_text - P S
gtk_editable_get_text S P
gtk_editable_set_text - P S
gtk_editable_set_position - P I
gtk_scrolled_window_new P
gtk_scrolled_window_set_child - P P
gtk_scrolled_window_set_policy - P I I
gtk_scrolled_window_set_min_content_width - P I
gtk_widget_get_root P P
gtk_root_get_focus P P
gtk_widget_is_ancestor I P P
gtk_text_view_new P
gtk_text_view_get_buffer P P
gtk_text_view_set_wrap_mode - P I
gtk_text_view_set_left_margin - P I
gtk_text_view_set_right_margin - P I
gtk_text_view_set_top_margin - P I
gtk_text_view_set_bottom_margin - P I
gtk_text_buffer_set_text - P S I
gtk_text_buffer_get_bounds - P P P
gtk_text_buffer_get_text P P P P I
gtk_drawing_area_new P
gtk_drawing_area_set_draw_func - P P P P
gtk_widget_queue_draw - P
gtk_widget_set_hexpand - P I
gtk_widget_set_vexpand - P I
gtk_widget_set_size_request - P I I
gtk_widget_set_halign - P I
gtk_widget_set_valign - P I
gtk_widget_set_visible - P I
gtk_widget_set_sensitive - P I
gtk_widget_set_focusable - P I
gtk_widget_grab_focus I P
gtk_widget_add_css_class - P S
gtk_widget_remove_css_class - P S
gtk_widget_add_controller - P P
gtk_event_controller_key_new P
gtk_event_controller_set_propagation_phase - P I
gtk_gesture_drag_new P
gtk_css_provider_new P
gtk_css_provider_load_from_data - P S L
gtk_style_context_add_provider_for_display - P P U
gtk_settings_get_default P
gdk_display_get_default P
""",
    "libgdk_pixbuf-2.0.so.0": """
gdk_pixbuf_loader_new_with_type P S P
gdk_pixbuf_loader_set_size - P I I
gdk_pixbuf_loader_write I P S L P
gdk_pixbuf_loader_close I P P
gdk_pixbuf_loader_get_pixbuf P P
""",
    "libgobject-2.0.so.0": """
g_object_ref P P
g_object_unref - P
g_signal_connect_data L P S P P P I
g_signal_emit_by_name - P S I I I I P
""",
    "libglib-2.0.so.0": """
g_main_loop_new P P I
g_main_loop_run - P
g_main_loop_quit - P
g_timeout_add U U P P
g_set_prgname - S
g_free - P
g_list_free - P
""",
    "libcairo.so.2": """
cairo_set_source_rgba - P D D D D
cairo_set_line_width - P D
cairo_set_line_cap - P I
cairo_set_line_join - P I
cairo_move_to - P D D
cairo_line_to - P D D
cairo_arc - P D D D D D
cairo_new_sub_path - P
cairo_new_path - P
cairo_close_path - P
cairo_fill - P
cairo_stroke - P
cairo_paint - P
cairo_select_font_face - P S I I
cairo_set_font_size - P D
cairo_text_extents - P S P
cairo_show_text - P S
cairo_image_surface_create P I I I
cairo_create P P
cairo_destroy - P
cairo_surface_destroy - P
cairo_surface_write_to_png I P S
""",
}


def _load(name, table):
    library = C.CDLL(name)
    for line in table.split("\n"):
        if line:
            function, result, *args = line.split()
            made = getattr(library, function)
            made.restype = _TYPES[result]
            made.argtypes = [_TYPES[arg] for arg in args]
            globals()[function] = made
    return library


_LIBRARIES = {name: _load(name, table) for name, table in _USED.items()}

_kept = []  # what GTK calls must stay


def _call(result, *args):
    kind = C.CFUNCTYPE(result, *args)

    def give(function):
        made = kind(function)
        _kept.append(made)
        return C.cast(made, P)
    return give


def on(widget, signal, do, *kinds, result=None):
    """Calls `do` with the signal's own arguments, of `kinds`."""
    made = _call(result, P, *kinds, P)(lambda _, *args: do(*args[:-1]))
    g_signal_connect_data(widget, signal.encode(), made, None, None, 0)


def every(ms, do):
    """Calls `do` every `ms` until it gives False."""
    g_timeout_add(ms, _call(C.c_int, P)(lambda _: do() is not False), None)


def after(thing, do):
    """`do(thing)` once GTK is done with what it is doing."""
    def once():
        do(thing)
        return False
    every(0, once)


# -- parts ---------------------------------------------------------------------

def box(*children, down=True, gap=8, css="", grow=False):
    made = gtk_box_new(1 if down else 0, gap)
    for child in children:
        gtk_box_append(made, child)
    return dressed(made, css, grow)


def seen(widget, shown):
    gtk_widget_set_visible(widget, int(bool(shown)))


def dressed(widget, css="", grow=False):
    for name in css.split():
        gtk_widget_add_css_class(widget, name.encode())
    if grow:
        gtk_widget_set_hexpand(widget, 1)
        gtk_widget_set_vexpand(widget, 1)
    return widget


def label(text="", css="", left=False):
    made = gtk_label_new(text.encode())
    if left:
        gtk_label_set_xalign(made, 0.0)
    return dressed(made, css)


def say(widget, text):
    gtk_label_set_text(widget, text.encode())


def button(text, do, css=""):
    made = gtk_button_new_with_label(text.encode())
    on(made, "clicked", do)
    return dressed(made, css)


def grid(rows, gap=8):
    made = gtk_grid_new()
    gtk_grid_set_row_spacing(made, gap)
    gtk_grid_set_column_spacing(made, gap)
    gtk_grid_set_row_homogeneous(made, 1)
    gtk_grid_set_column_homogeneous(made, 1)
    for y, row in enumerate(rows):
        for x, widget in enumerate(row):
            dressed(widget, grow=True)
            gtk_grid_attach(made, widget, x, y, 1, 1)
    return made


def drawing(draw, w, h):
    """An area that `draw(Pen, w, h)` fills."""
    made = gtk_drawing_area_new()
    gtk_widget_set_size_request(made, w, h)
    call = _call(None, P, P, C.c_int, C.c_int, P)(lambda _, cr, w, h, __: draw(Pen(cr), w, h))
    gtk_drawing_area_set_draw_func(made, call, None, None)
    return dressed(made, grow=True)


_room = [1, 1]


def _fit(loader, wide, high, _):
    by = min(1, *(room / side for room, side in zip(_room, (wide, high))))
    gdk_pixbuf_loader_set_size(loader, *(max(1, round(side * by)) for side in (wide, high)))


_fitted = _call(None, P, C.c_int, C.c_int, P)(_fit)


def small_picture(path, w, h):
    """What a file shows, no larger than this; None for what is no picture.
    Its name tells its kind: this system has no index to tell it from what is
    in the file, and GTK opens nothing it cannot tell."""
    kind = path.suffix[1:].lower()
    loader = gdk_pixbuf_loader_new_with_type({"jpg": "jpeg"}.get(kind, kind).encode(), None)
    if not loader:
        return None
    _room[:] = w, h
    g_signal_connect_data(loader, b"size-prepared", _fitted, None, None, 0)
    try:
        held = path.read_bytes()
        read = gdk_pixbuf_loader_write(loader, held, len(held), None)
    except OSError:
        read = 0
    whole = gdk_pixbuf_loader_close(loader, None) and read
    made = gdk_pixbuf_loader_get_pixbuf(loader) if whole else None
    if made:
        g_object_ref(made)
    g_object_unref(loader)
    return made


def pictured(path, draw, w, h):
    """Saves what `draw(Pen, w, h)` draws as a picture: whole, or not at all."""
    surface = cairo_image_surface_create(0, w, h)
    cr = cairo_create(surface)
    new = path.with_name(f".{path.name}.new")
    try:
        draw(Pen(cr), w, h)
        failed = cairo_surface_write_to_png(surface, os.fsencode(new))
    finally:
        cairo_destroy(cr)
        cairo_surface_destroy(surface)
    if failed:
        new.unlink(missing_ok=True)
        raise OSError(5, "絵を書けません")
    os.replace(new, path)


def keys(widget, do, first=False):
    """`do(name of the key)` gives True for a key it took. `first`: before the
    part the keyboard is on."""
    control = gtk_event_controller_key_new()
    if first:
        gtk_event_controller_set_propagation_phase(control, 1)
    on(control, "key-pressed", lambda key, _, __: int(bool(do(_key(key)))),
       C.c_uint, C.c_uint, C.c_uint, result=C.c_int)
    gtk_widget_add_controller(widget, control)


KEYS = {0xFF51: "left", 0xFF52: "up", 0xFF53: "right", 0xFF54: "down", 0xFF0D: "enter", 0xFF8D: "enter",
        0xFF1B: "esc", 0xFF08: "back"}


def _key(value):
    # A character past Latin-1 is its number and this bit.
    return KEYS.get(value) or chr(value & 0x1FFFF if value & 0x1000000 else min(value, 0xFFFF))


def drags(widget, begin, move, end):
    """A press at `begin(x, y)`, its way `move(x, y)` and its end."""
    control = gtk_gesture_drag_new()
    at = [0.0, 0.0]

    def began(x, y):
        at[:] = x, y
        begin(x, y)
    two = (C.c_double, C.c_double)
    on(control, "drag-begin", began, *two)
    on(control, "drag-update", lambda x, y: move(at[0] + x, at[1] + y), *two)
    on(control, "drag-end", lambda x, y: end(), *two)
    gtk_widget_add_controller(widget, control)


class Pen:
    """A cairo context."""

    def __init__(self, cr):
        self.cr = cr

    def color(self, color, alpha=1.0):
        parts = (int(color[at:at + 2], 16) / 255 for at in (1, 3, 5))
        cairo_set_source_rgba(self.cr, *parts, alpha)

    def ground(self, color):
        self.color(color)
        cairo_paint(self.cr)

    def tile(self, x, y, w, h, radius, color, alpha=1.0):
        cr, right, half = self.cr, 1.5707963, 3.1415927
        cairo_new_sub_path(cr)
        for cx, cy, start in ((x + w - radius, y + radius, -right), (x + w - radius, y + h - radius, 0),
                              (x + radius, y + h - radius, right), (x + radius, y + radius, half)):
            cairo_arc(cr, cx, cy, radius, start, start + right)
        cairo_close_path(cr)
        self.color(color, alpha)
        cairo_fill(cr)

    def dot(self, x, y, radius, color, alpha=1.0):
        cairo_new_path(self.cr)
        cairo_arc(self.cr, x, y, radius, 0, 6.2831853)
        self.color(color, alpha)
        cairo_fill(self.cr)

    def arc(self, x, y, radius, start, end, width, color, alpha=1.0):
        cairo_new_path(self.cr)
        cairo_arc(self.cr, x, y, radius, start, end)
        self.line_of(width, color, alpha)

    def line(self, points, width, color):
        cairo_new_path(self.cr)
        for at, (x, y) in enumerate(points):
            (cairo_line_to if at else cairo_move_to)(self.cr, x, y)
        self.line_of(width, color, 1.0)

    def line_of(self, width, color, alpha):
        self.color(color, alpha)
        cairo_set_line_width(self.cr, width)
        cairo_set_line_cap(self.cr, 1)
        cairo_set_line_join(self.cr, 1)
        cairo_stroke(self.cr)

    def text(self, x, y, text, size, color, bold=False):
        """`text` with its middle at (x, y)."""
        cairo_select_font_face(self.cr, b"sans-serif", 0, int(bold))
        cairo_set_font_size(self.cr, size)
        extents = (C.c_double * 6)()  # x and y bearing, width, height, advances
        cairo_text_extents(self.cr, text.encode(), extents)
        cairo_move_to(self.cr, x - extents[0] - extents[2] / 2, y - extents[1] - extents[3] / 2)
        self.color(color)
        cairo_show_text(self.cr, text.encode())


# -- what is saved ---------------------------------------------------------------

def kept(name, otherwise):
    """What was saved as `name`: text, or for `.json` what it holds."""
    try:
        text = (HOME / name).read_text(encoding="utf-8")
        return json.loads(text) if name.endswith(".json") else text
    except (OSError, ValueError):
        return otherwise


def keep(name, what):
    """Saves it: whole, or as it was before."""
    text = json.dumps(what, ensure_ascii=False) if name.endswith(".json") else what
    new = HOME / (name + ".new")
    with open(new, "w", encoding="utf-8") as out:
        out.write(text)
        out.flush()
        os.fsync(out.fileno())
    os.replace(new, HOME / name)


# -- the window --------------------------------------------------------------------

STYLE = """
* { font-family: "Noto Sans JP", sans-serif; font-size: 15px; }
window { background: #14151a; color: #ececf1; }
headerbar { background: #1a1b22; color: #ececf1; min-height: 40px; box-shadow: none;
            border-bottom: 1px solid #2a2c36; }
.pad { padding: 16px; }
.soft { color: #9a9cab; }
.small { font-size: 13px; }
.big { font-size: 34px; }
button { background: #23252f; color: #ececf1; border: 1px solid #343745; border-radius: 9px;
         padding: 6px 14px; box-shadow: none; text-shadow: none; }
button:hover { background: #2d303d; border-color: #5b8def; }
button:active { background: #3a3e50; }
button.main { background: #5b8def; border-color: #5b8def; color: #0d1018; }
button.main:hover { background: #7aa3f5; }
button.live { border-color: #5b8def; color: #a9c4ff; }
button.flat { background: transparent; border-color: transparent; }
entry { background: #1d1f28; color: #ececf1; border: 1px solid #343745; border-radius: 9px;
        padding: 8px 12px; }
selection { background: #35549a; color: #ffffff; }
textview, textview text { background: #14151a; color: #ececf1; caret-color: #5b8def; }
"""


def show(ident, title, build, w, h, style=""):
    """Opens a window with what `build(window)` gives: a part, or a part and
    the parts of the title row's right. Comes back when it is closed."""
    g_set_prgname(ident.encode())
    gtk_init()
    provider = gtk_css_provider_new()
    gtk_css_provider_load_from_data(provider, (STYLE + style).encode(), -1)
    gtk_style_context_add_provider_for_display(gdk_display_get_default(), provider, 800)
    window = gtk_window_new()
    gtk_window_set_title(window, title.encode())
    gtk_window_set_default_size(window, w, h)
    made = build(window)
    child, *parts = made if isinstance(made, tuple) else (made,)
    bar = gtk_header_bar_new()
    for part in parts:
        gtk_header_bar_pack_end(bar, part)
    gtk_window_set_titlebar(window, bar)
    gtk_window_set_child(window, child)
    loop = g_main_loop_new(None, 0)
    on(window, "close-request", lambda: g_main_loop_quit(loop) or 0, result=C.c_int)
    gtk_window_present(window)
    print(f"{title} を開きました", flush=True)
    g_main_loop_run(loop)
    sys.stdout.flush()
