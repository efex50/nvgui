#!/usr/bin/env python3
"""E2E için GTK3 pano ve sürükle-bırak uygulaması. Hem nvgui'nin dışında (masaüstü
uygulaması) hem içinde (gömülü uygulama) çalışır; olayları günlüğe yazar.

  clip_app.py <günlük> [--title ad] [--cmd dosya] [--drag dosya...]

Komutlar `--cmd` dosyasından satır satır okunur; aynıları tuşlarla da verilir:
  text <metin> (c)   | png <yol> (i)   | get (v)
"""
import sys

import gi

gi.require_version("Gdk", "3.0")
gi.require_version("Gtk", "3.0")
from gi.repository import Gdk, GdkPixbuf, GLib, Gtk  # noqa: E402

args = sys.argv[1:]
LOG = open(args.pop(0), "a", buffering=1)
TITLE, CMD, DRAG = "clip", None, []
while args:
    arg = args.pop(0)
    if arg == "--title":
        TITLE = args.pop(0)
    elif arg == "--cmd":
        CMD = args.pop(0)
    elif arg == "--drag":
        DRAG, args = args, []


def log(*parts):
    LOG.write(" ".join(str(p) for p in parts) + "\n")


clip = Gtk.Clipboard.get(Gdk.SELECTION_CLIPBOARD)


def run(line):
    op, _, arg = line.partition(" ")
    if op == "text":
        clip.set_text(arg, -1)
        log("copied text")
    elif op == "png":
        clip.set_image(GdkPixbuf.Pixbuf.new_from_file(arg))
        log("copied png")
    elif op == "get":
        targets = clip.wait_for_targets()
        names = [t.name() for t in targets[1]] if targets[0] else []
        if "image/png" in names:
            image = clip.wait_for_image()
            px = image.get_pixels()
            log("image", image.get_width(), image.get_height(), px[0], px[1], px[2])
        else:
            text = clip.wait_for_text()
            log("text", repr(text))


def poll():
    try:
        with open(CMD, encoding="utf-8") as f:
            lines = f.read().splitlines()
    except FileNotFoundError:
        return True
    if lines:
        open(CMD, "w").close()
        for line in lines:
            run(line)
    return True


def on_key(_w, ev):
    name = Gdk.keyval_name(ev.keyval)
    if name == "c":
        run("text uygulamadan ğ 🙂")
    elif name == "i":
        run("png " + LOG.name + ".png")
    elif name == "v":
        run("get")
    return False


win = Gtk.Window(title=TITLE)
win.set_default_size(300, 300)
win.connect("destroy", Gtk.main_quit)
win.connect("key-press-event", on_key)
box = Gtk.EventBox()
box.add(Gtk.Label(label=TITLE))
win.add(box)

uris = [GLib.filename_to_uri(path, None) for path in DRAG]
if uris:
    box.drag_source_set(Gdk.ModifierType.BUTTON1_MASK, [], Gdk.DragAction.COPY)
    box.drag_source_add_uri_targets()
    box.connect("drag-data-get", lambda _w, _c, data, _i, _t: data.set_uris(uris))
    box.connect("drag-end", lambda *_: log("drag-end"))
    box.connect("drag-failed", lambda _w, _c, result: log("drag-failed", result.value_nick))
else:
    win.drag_dest_set(Gtk.DestDefaults.ALL, [], Gdk.DragAction.COPY)
    win.drag_dest_add_uri_targets()
    win.connect(
        "drag-data-received",
        lambda _w, _c, _x, _y, data, _i, _t: log("drop", *data.get_uris()),
    )

if CMD:
    GLib.timeout_add(50, poll)
win.show_all()
log("ready")
Gtk.main()
