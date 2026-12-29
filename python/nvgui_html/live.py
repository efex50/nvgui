"""Etkileşimli HTML önizlemesi: adres çubuğu olmayan tek WebKitGTK sayfası.

Kullanım: live.py --check | live.py <sayfa.html>
Sayfanın klasöründe bir dosya değişince yeniden yüklenir; kaydırma yerini WebKit korur.
"""

import os
import sys

KURULUM = "Fedora: sudo dnf install webkitgtk6.0 python3-gobject"
# Bağımlılık klasörleri ve çok büyük ağaçlar izlenmez.
ATLA = {"node_modules", "__pycache__"}
EN_COK_KLASOR = 256

try:
    import gi

    gi.require_version("Gtk", "4.0")
    gi.require_version("WebKit", "6.0")
    from gi.repository import Gio, GLib, Gtk, WebKit
except (ImportError, ValueError) as error:
    print(f"canlı önizleme desteklenmiyor: WebKitGTK yok ({error}). {KURULUM}", file=sys.stderr)
    sys.exit(3)


def folders(root):
    found = []
    for path, names, _ in os.walk(root):
        names[:] = [n for n in names if n not in ATLA and not n.startswith(".")]
        found.append(path)
        if len(found) == EN_COK_KLASOR:
            break
    return found


class Preview:
    def __init__(self, app, path):
        self.root = os.path.dirname(path)
        self.monitors = {}
        self.timer = 0
        context = WebKit.WebContext.get_default()
        context.set_cache_model(WebKit.CacheModel.DOCUMENT_VIEWER)
        # Çerez ve yerel depo diske yazılmaz.
        self.view = WebKit.WebView(network_session=WebKit.NetworkSession.new_ephemeral())
        self.view.connect("web-process-terminated", self.terminated)
        self.view.load_uri(Gio.File.new_for_path(path).get_uri())
        # Saydam kaydırma çubuğu boştayken de saniyede ~45 kare çizdiriyor.
        Gtk.Settings.get_default().set_property("gtk-overlay-scrolling", False)
        self.watch()
        window = Gtk.ApplicationWindow(application=app, decorated=False, child=self.view)
        window.set_title(os.path.basename(path))
        window.present()

    def watch(self):
        for path in folders(self.root):
            if path not in self.monitors:
                try:
                    monitor = Gio.File.new_for_path(path).monitor_directory(
                        Gio.FileMonitorFlags.WATCH_MOVES, None
                    )
                except GLib.Error:
                    continue
                monitor.connect("changed", self.changed)
                self.monitors[path] = monitor

    def changed(self, _monitor, file, other, event):
        if event == Gio.FileMonitorEvent.ATTRIBUTE_CHANGED:
            return
        # Düzenleyicinin yedek ve takas dosyaları sayfayı iki kez yüklemesin.
        names = [f.get_basename() for f in (file, other) if f]
        if all(n.startswith(".") or n.endswith(("~", ".swp", ".swx")) or n == "4913" for n in names):
            return
        if not self.timer:
            self.timer = GLib.timeout_add(40, self.reload)

    def reload(self):
        self.timer = 0
        self.watch()
        self.view.reload_bypass_cache()
        return GLib.SOURCE_REMOVE

    def terminated(self, _view, _reason):
        print("sayfanın süreci çöktü; dosya kaydedilince yeniden denenir", file=sys.stderr)


def main():
    if sys.argv[1:] == ["--check"]:
        return 0
    if len(sys.argv) != 2:
        print(__doc__, file=sys.stderr)
        return 2
    path = os.path.realpath(sys.argv[1])
    app = Gtk.Application(application_id="nvgui.html", flags=Gio.ApplicationFlags.NON_UNIQUE)
    app.connect("activate", lambda a: setattr(a, "preview", Preview(a, path)))
    return app.run([])


if __name__ == "__main__":
    sys.exit(main())
