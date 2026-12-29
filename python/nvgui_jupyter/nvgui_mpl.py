"""Çekirdek içinde yüklenen matplotlib arka ucu (`MPLBACKEND=module://nvgui_mpl`).

Figürler PNG olarak yayımlanır ve bellekte tutulur; kaydırma/yakınlaştırma eksen
sınırlarını değiştirip veriyi yeniden çizer.
"""

import itertools
import json
import math
import os

from IPython import get_ipython
from IPython.display import publish_display_data
from matplotlib._pylab_helpers import Gcf
from matplotlib.backend_bases import FigureManagerBase
from matplotlib.backends.backend_agg import FigureCanvasAgg

FigureCanvas = FigureCanvasAgg
FigureManager = FigureManagerBase

# Eski figürler belleği doldurmasın.
KEEP = 16
_figures = {}
_ids = itertools.count(1)
_revisions = itertools.count(1)


def _limits(axes):
    if hasattr(axes, "get_zlim"):
        return (axes.get_xlim(), axes.get_ylim(), axes.get_zlim(), axes.elev, axes.azim)
    return (axes.get_xlim(), axes.get_ylim())


def _finite(value):
    number = float(value)
    return number if math.isfinite(number) else None


def _render(fid, figure):
    path = os.path.join(os.environ["NVGUI_PLOT_DIR"], f"figure{fid}-{next(_revisions)}.png")
    figure.savefig(path, format="png")
    axes = [
        {"xlim": [_finite(v) for v in a.get_xlim()], "ylim": [_finite(v) for v in a.get_ylim()]}
        for a in figure.axes
    ]
    return {"fid": fid, "path": path, "axes": axes}


def flush():
    for number, manager in list(Gcf.figs.items()):
        figure = manager.canvas.figure
        try:
            if figure.axes or figure.texts or figure.images:
                fid = next(_ids)
                info = _render(fid, figure)
                _figures[fid] = (figure, [_limits(a) for a in figure.axes])
                while len(_figures) > KEEP:
                    del _figures[next(iter(_figures))]
                publish_display_data({"application/vnd.nvgui.figure+json": info, "text/plain": "<grafik>"})
        finally:
            # Çizim hata verse de figür bir sonraki hücreye kalmasın.
            Gcf.destroy(number)


def show(*args, **kwargs):
    flush()


def _scaled(axis, limits, shift, factor):
    """Sınırları eksenin ölçek uzayında (log dahil) kaydırır ve yakınlaştırır."""
    transform = axis.get_transform()
    try:
        low, high = (float(v) for v in transform.transform(limits))
        if not (math.isfinite(low) and math.isfinite(high)):
            return limits
        center = (low + high) / 2 + shift * (high - low)
        half = (high - low) / 2 / factor
        target_low, target_high = center - half, center + half
        if not (math.isfinite(target_low) and math.isfinite(target_high)):
            return limits
        scaled = transform.inverted().transform([target_low, target_high])
        new_low, new_high = (float(v) for v in scaled)
    except (OverflowError, ValueError):
        return limits
    if not (math.isfinite(new_low) and math.isfinite(new_high)) or new_low == new_high:
        return limits
    if getattr(axis, "get_scale", lambda: None)() == "log" and (new_low <= 0 or new_high <= 0):
        return limits
    return [new_low, new_high]


def view(fid, action, dx=0.0, dy=0.0, factor=1.0):
    if fid not in _figures:
        raise KeyError("grafik artık bellekte değil; hücreyi yeniden çalıştırın")
    figure, original = _figures[fid]
    if not math.isfinite(factor) or factor <= 0:
        raise ValueError("geçersiz yakınlaştırma")
    done_x, done_y = set(), set()
    for axes, start in zip(figure.axes, original):
        if axes.get_label() == "<colorbar>":
            continue
        threed = hasattr(axes, "get_zlim")
        if action == "reset":
            axes.set_xlim(start[0])
            axes.set_ylim(start[1])
            if threed:
                axes.set_zlim(start[2])
                axes.view_init(start[3], start[4])
        elif threed:
            axes.view_init(axes.elev + dy * 90, axes.azim - dx * 90)
            for name in "xyz":
                axis = getattr(axes, f"{name}axis")
                setter = getattr(axes, f"set_{name}lim")
                setter(_scaled(axis, getattr(axes, f"get_{name}lim")(), 0, factor))
        else:
            # Paylaşılan eksen bir kez kaydırılır; yoksa hareket ikiye katlanır.
            if axes not in done_x:
                axes.set_xlim(_scaled(axes.xaxis, axes.get_xlim(), dx, factor))
                done_x.update(axes.get_shared_x_axes().get_siblings(axes))
            if axes not in done_y:
                axes.set_ylim(_scaled(axes.yaxis, axes.get_ylim(), dy, factor))
                done_y.update(axes.get_shared_y_axes().get_siblings(axes))
    return json.dumps(_render(fid, figure), allow_nan=False)


if get_ipython() is not None:
    get_ipython().events.register("post_execute", flush)
