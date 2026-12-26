#!/usr/bin/env python3
"""E2E için GTK3 uygulaması: menü (popup grab), diyalog ve açılış ekranı; olayları dosyaya yazar."""
import sys

import gi

gi.require_version("Gdk", "3.0")
gi.require_version("Gtk", "3.0")
from gi.repository import Gdk, GLib, Gtk  # noqa: E402

LOG = open(sys.argv[1], "a", buffering=1)
SPLASH = "--splash" in sys.argv


def log(*parts):
    LOG.write(" ".join(str(p) for p in parts) + "\n")


CSS = b"""
window.main { background: #0000ff; }
window.dlg, window.dlg box { background: #00ff00; }
menu { background: #ff0000; }
menuitem { min-width: 160px; min-height: 30px; }
"""


def on_key(widget, ev, who):
    log("key", who, Gdk.keyval_name(ev.keyval))
    if who == "main" and ev.keyval == Gdk.KEY_d:
        open_dialog(widget)
    if who == "dialog" and ev.keyval == Gdk.KEY_q:
        widget.destroy()
    return False


def on_release(_widget, ev, who):
    log("release", who, Gdk.keyval_name(ev.keyval))
    return False


def open_dialog(parent):
    dlg = Gtk.Window(title="dialog")
    dlg.set_transient_for(parent)
    dlg.set_modal(True)
    dlg.set_default_size(200, 120)
    dlg.get_style_context().add_class("dlg")
    dlg.connect("key-press-event", on_key, "dialog")
    dlg.connect("destroy", lambda *_: log("dialog-closed"))
    dlg.show_all()
    log("dialog-open")


def open_main():
    win = Gtk.Window(title="main")
    win.get_style_context().add_class("main")
    win.connect("key-press-event", on_key, "main")
    win.connect("key-release-event", on_release, "main")
    win.connect("destroy", Gtk.main_quit)
    win.connect("size-allocate", lambda _w, a: log("size", a.width, a.height))

    menu = Gtk.Menu()
    for name in ("bir", "iki", "uc"):
        item = Gtk.MenuItem(label=name)
        item.connect("activate", lambda _i, n=name: log("menu", n))
        menu.append(item)
    menu.show_all()
    menu.connect("map", lambda *_: log("menu-open"))
    menu.connect("unmap", lambda *_: log("menu-closed"))

    def on_button(_w, ev):
        log("button", ev.button, int(ev.x), int(ev.y))
        if ev.button == 3:
            menu.popup_at_pointer(ev)
        return True

    win.add_events(Gdk.EventMask.BUTTON_PRESS_MASK)
    win.connect("button-press-event", on_button)
    win.show_all()


provider = Gtk.CssProvider()
provider.load_from_data(CSS)
Gtk.StyleContext.add_provider_for_screen(
    Gdk.Screen.get_default(), provider, Gtk.STYLE_PROVIDER_PRIORITY_USER
)
if SPLASH:
    splash = Gtk.Window(title="splash")
    splash.set_default_size(150, 100)
    splash.show_all()
    # Asıl pencere açılış ekranı kapanmadan önce açılır.
    GLib.timeout_add(500, lambda: (open_main(), False)[1])
    GLib.timeout_add(900, lambda: (splash.destroy(), False)[1])
else:
    open_main()
Gtk.main()
