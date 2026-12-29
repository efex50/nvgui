"""nvgui_jupyter Python modülleri için gerileme testleri (yalnız standart kütüphane)."""

import base64
import copy
import importlib.util
import io
import json
import math
import os
import shutil
import signal
import sys
import tempfile
import types
import unittest
from unittest import mock

ROOT = os.path.abspath(os.path.join(os.path.dirname(__file__), "..", ".."))
SRC = os.path.join(ROOT, "python", "nvgui_jupyter")


def _load_module(name, filename, stubs=None):
    path = os.path.join(SRC, filename)
    spec = importlib.util.spec_from_file_location(name, path)
    module = importlib.util.module_from_spec(spec)
    with mock.patch.dict(sys.modules, stubs or {}):
        spec.loader.exec_module(module)
    return module


def _strict_json_loads(raw):
    def reject(token):
        raise AssertionError(f"geçersiz JSON sabiti: {token}")

    return json.loads(raw, parse_constant=reject)


def _load_ipynb():
    return _load_module("nvgui_test_ipynb", "ipynb.py")


def _load_bridge():
    ipykernel = types.ModuleType("ipykernel")

    zmq = types.ModuleType("zmq")
    zmq.Poller = object
    zmq.POLLIN = 1

    jupyter_client = types.ModuleType("jupyter_client")
    jupyter_client.__path__ = []

    class FakeKernelManager:
        has_kernel = False

        def start_kernel(self, **kwargs):
            pass

        def client(self):
            return None

        def shutdown_kernel(self, now=False):
            pass

        def interrupt_kernel(self):
            pass

        def restart_kernel(self, now=False):
            pass

        def is_alive(self):
            return False

    jupyter_client.KernelManager = FakeKernelManager

    kernelspec = types.ModuleType("jupyter_client.kernelspec")

    class FakeKernelSpec:
        def __init__(self, **kwargs):
            self.__dict__.update(kwargs)

    kernelspec.KernelSpec = FakeKernelSpec

    stubs = {
        "ipykernel": ipykernel,
        "zmq": zmq,
        "jupyter_client": jupyter_client,
        "jupyter_client.kernelspec": kernelspec,
    }
    return _load_module("nvgui_test_bridge", "bridge.py", stubs)


def _load_nvgui_mpl():
    ipython = types.ModuleType("IPython")
    ipython.__path__ = []
    ipython.get_ipython = lambda: None

    ipython_display = types.ModuleType("IPython.display")
    ipython_display.publish_display_data = lambda data: None

    matplotlib = types.ModuleType("matplotlib")
    matplotlib.__path__ = []

    pylab_helpers = types.ModuleType("matplotlib._pylab_helpers")
    pylab_helpers.Gcf = types.SimpleNamespace(figs={}, destroy=lambda number: None)

    backend_bases = types.ModuleType("matplotlib.backend_bases")
    backend_bases.FigureManagerBase = type("FigureManagerBase", (), {})

    backends = types.ModuleType("matplotlib.backends")
    backends.__path__ = []

    backend_agg = types.ModuleType("matplotlib.backends.backend_agg")
    backend_agg.FigureCanvasAgg = type("FigureCanvasAgg", (), {})

    stubs = {
        "IPython": ipython,
        "IPython.display": ipython_display,
        "matplotlib": matplotlib,
        "matplotlib._pylab_helpers": pylab_helpers,
        "matplotlib.backend_bases": backend_bases,
        "matplotlib.backends": backends,
        "matplotlib.backends.backend_agg": backend_agg,
    }
    return _load_module("nvgui_test_mpl", "nvgui_mpl.py", stubs)


ipynb = _load_ipynb()
bridge = _load_bridge()
nvgui_mpl = _load_nvgui_mpl()


class _ExpTransform:
    def __init__(self, overflow_as_inf=False):
        self.overflow_as_inf = overflow_as_inf

    def transform(self, values):
        if self.overflow_as_inf:
            return [float("inf") if v > 308 else (0.0 if v < -324 else 10.0 ** v) for v in values]
        return [10.0 ** v for v in values]


class _LogTransform:
    def __init__(self, overflow_as_inf=False):
        self.overflow_as_inf = overflow_as_inf

    def transform(self, values):
        return [math.log10(v) if v > 0 else float("-inf") for v in values]

    def inverted(self):
        return _ExpTransform(self.overflow_as_inf)


class _FakeScaleAxis:
    def __init__(self, scale="log", overflow_as_inf=False):
        self._scale = scale
        self._transform = _LogTransform(overflow_as_inf)

    def get_transform(self):
        return self._transform

    def get_scale(self):
        return self._scale


class _FakeShared:
    def get_siblings(self, axes):
        return [axes]


class _FakeAxes:
    def __init__(self, xlim, ylim, scale="log", overflow_as_inf=False):
        self._xlim = tuple(xlim)
        self._ylim = tuple(ylim)
        self.xaxis = _FakeScaleAxis(scale, overflow_as_inf)
        self.yaxis = _FakeScaleAxis(scale, overflow_as_inf)

    def get_label(self):
        return ""

    def get_xlim(self):
        return self._xlim

    def set_xlim(self, limits):
        self._xlim = tuple(limits)

    def get_ylim(self):
        return self._ylim

    def set_ylim(self, limits):
        self._ylim = tuple(limits)

    def get_shared_x_axes(self):
        return _FakeShared()

    def get_shared_y_axes(self):
        return _FakeShared()


class _FakeFigure:
    def __init__(self, axes):
        self.axes = list(axes)

    def savefig(self, path, format="png"):
        with open(path, "wb") as file:
            file.write(b"png")


class IpynbTitleTests(unittest.TestCase):
    def test_code_cell_metadata_title_prefixes_preserved(self):
        titles = (
            "[markdown] notlar",
            "[md] x",
            "[raw] y",
            "[code] z",
            "  [markdown] bosluklu",
        )
        for title in titles:
            with self.subTest(title=title):
                cell = {
                    "cell_type": "code",
                    "id": "cell1234",
                    "execution_count": 7,
                    "metadata": {"title": title, "tags": ["koru"], "custom": {"a": 1}},
                    "source": ["x = 1\n", "x + 1"],
                    "outputs": [
                        {
                            "output_type": "execute_result",
                            "execution_count": 7,
                            "data": {"text/plain": ["2"]},
                            "metadata": {},
                        }
                    ],
                    "extra_field": {"keep": True},
                }
                notebook = {
                    "cells": [cell],
                    "metadata": {"kernelspec": {"name": "python3"}},
                    "nbformat": 4,
                    "nbformat_minor": 5,
                }
                text = ipynb.to_text(notebook)
                self.assertTrue(text.splitlines()[0].startswith("# %% [code] "))
                parsed = ipynb.parse(text)
                self.assertEqual(len(parsed), 1)
                self.assertEqual(parsed[0]["type"], "code")
                self.assertEqual(parsed[0]["title"], title.strip())

                merged = ipynb.merge(copy.deepcopy(notebook), text, [])
                self.assertEqual(len(merged["cells"]), 1)
                got = merged["cells"][0]
                self.assertEqual(got["cell_type"], "code")
                self.assertEqual(got["id"], "cell1234")
                self.assertEqual(got["execution_count"], 7)
                self.assertEqual(got["outputs"], cell["outputs"])
                self.assertEqual(got["source"], cell["source"])
                self.assertEqual(got["extra_field"], {"keep": True})
                self.assertEqual(got["metadata"]["tags"], ["koru"])
                self.assertEqual(got["metadata"]["custom"], {"a": 1})
                if title == title.strip():
                    self.assertEqual(got["metadata"], cell["metadata"])
                else:
                    self.assertEqual(got["metadata"]["title"], title.strip())

    def test_parse_tag_variants(self):
        text = "\n".join(
            (
                "# %% [code] a",
                "x = 1",
                "# %% [markdown] b",
                "# yazi",
                "# %% [md] c",
                "# kisa",
                "# %% [raw] d",
                "# ham",
                "# %% e",
                "y = 2",
                "# %% [code] [markdown] f",
                "z = 3",
                "# %% [code]",
                "w = 4",
            )
        )
        parsed = ipynb.parse(text)
        self.assertEqual(
            [(c["type"], c["title"], c["source"]) for c in parsed],
            [
                ("code", "a", "x = 1"),
                ("markdown", "b", "yazi"),
                ("markdown", "c", "kisa"),
                ("raw", "d", "ham"),
                ("code", "e", "y = 2"),
                ("code", "[markdown] f", "z = 3"),
                ("code", "", "w = 4"),
            ],
        )


class BridgeStopTests(unittest.TestCase):
    def test_stop_ignores_signals_and_completes_shutdown(self):
        old_term = signal.getsignal(signal.SIGTERM)
        old_hup = signal.getsignal(signal.SIGHUP)
        self.addCleanup(signal.signal, signal.SIGTERM, old_term)
        self.addCleanup(signal.signal, signal.SIGHUP, old_hup)

        def fail_on_signal(*args):
            raise SystemExit(0)

        signal.signal(signal.SIGTERM, fail_on_signal)
        signal.signal(signal.SIGHUP, fail_on_signal)

        instance = bridge.Bridge()
        plots_dir = instance.plots
        self.addCleanup(shutil.rmtree, plots_dir, True)

        state = {"stop_channels": 0, "shutdown": [], "completed": False}

        class FakeClient:
            def stop_channels(self):
                state["stop_channels"] += 1

        class FakeManager:
            has_kernel = True

            def shutdown_kernel(self, now=False):
                self_term = signal.getsignal(signal.SIGTERM)
                self_hup = signal.getsignal(signal.SIGHUP)
                if self_term is not signal.SIG_IGN or self_hup is not signal.SIG_IGN:
                    raise AssertionError("sinyaller SIG_IGN yapılmamış")
                state["shutdown"].append(now)
                os.kill(os.getpid(), signal.SIGTERM)
                os.kill(os.getpid(), signal.SIGHUP)
                self.has_kernel = False
                state["completed"] = True

        instance.client = FakeClient()
        instance.manager = FakeManager()

        instance.stop()
        self.assertIs(signal.getsignal(signal.SIGTERM), signal.SIG_IGN)
        self.assertIs(signal.getsignal(signal.SIGHUP), signal.SIG_IGN)
        self.assertTrue(state["completed"])
        self.assertEqual(state["stop_channels"], 1)
        self.assertEqual(state["shutdown"], [True])
        self.assertFalse(os.path.exists(plots_dir))

        # İkinci çağrı güvenli ve etkisiz olmalı.
        instance.stop()
        self.assertEqual(state["stop_channels"], 1)
        self.assertEqual(state["shutdown"], [True])


class BridgeJsonAndViewTests(unittest.TestCase):
    def _make_bridge(self):
        instance = bridge.Bridge()
        self.addCleanup(shutil.rmtree, instance.plots, True)
        return instance

    def _capture(self, func, *args, **kwargs):
        buffer = io.StringIO()
        with mock.patch.object(sys, "stdout", buffer):
            func(*args, **kwargs)
        return [_strict_json_loads(line) for line in buffer.getvalue().splitlines()]

    def test_emit_sanitizes_non_finite_floats(self):
        events = self._capture(
            bridge.emit,
            "view",
            req=1,
            axes=[{"xlim": [float("inf"), float("-inf")], "ylim": [float("nan"), 2.5]}],
            score=float("nan"),
            pair=(1.0, float("inf")),
        )
        self.assertEqual(
            events,
            [
                {
                    "ev": "view",
                    "req": 1,
                    "axes": [{"xlim": [None, None], "ylim": [None, 2.5]}],
                    "score": None,
                    "pair": [1.0, None],
                }
            ],
        )

    def test_shell_view_errors_emit_view_error(self):
        cases = (
            ("missing_data", {"status": "ok", "user_expressions": {"nvgui": {"status": "ok"}}}),
            (
                "missing_text_plain",
                {"status": "ok", "user_expressions": {"nvgui": {"status": "ok", "data": {}}}},
            ),
            (
                "none_data",
                {"status": "ok", "user_expressions": {"nvgui": {"status": "ok", "data": None}}},
            ),
            (
                "bad_python_syntax",
                {
                    "status": "ok",
                    "user_expressions": {"nvgui": {"status": "ok", "data": {"text/plain": "{bozuk"}}},
                },
            ),
            (
                "bad_python_expr",
                {
                    "status": "ok",
                    "user_expressions": {"nvgui": {"status": "ok", "data": {"text/plain": "foo()"}}},
                },
            ),
            (
                "invalid_json",
                {
                    "status": "ok",
                    "user_expressions": {"nvgui": {"status": "ok", "data": {"text/plain": "'{bozuk'"}}},
                },
            ),
            (
                "non_string_literal",
                {
                    "status": "ok",
                    "user_expressions": {"nvgui": {"status": "ok", "data": {"text/plain": "123"}}},
                },
            ),
            (
                "non_dict_json",
                {
                    "status": "ok",
                    "user_expressions": {"nvgui": {"status": "ok", "data": {"text/plain": "'[1, 2]'"}}},
                },
            ),
            (
                "colliding_req_key",
                {
                    "status": "ok",
                    "user_expressions": {
                        "nvgui": {"status": "ok", "data": {"text/plain": "'{\"req\": 99}'"}}
                    },
                },
            ),
        )
        instance = self._make_bridge()
        for name, content in cases:
            with self.subTest(case=name):
                msg_id = f"msg-{name}"
                instance.pending[msg_id] = {"kind": "view", "id": 42}
                message = {"parent_header": {"msg_id": msg_id}, "content": content}
                events = self._capture(instance.shell, message)
                self.assertNotIn(msg_id, instance.pending)
                self.assertEqual(len(events), 1)
                self.assertEqual(events[0]["ev"], "view")
                self.assertEqual(events[0]["req"], 42)
                self.assertIsInstance(events[0].get("error"), str)
                self.assertTrue(events[0]["error"])

    def test_shell_view_valid_payload(self):
        instance = self._make_bridge()
        payload = {"fid": 3, "path": "/tmp/f.png", "axes": [{"xlim": [0.0, 1.0], "ylim": [None, 2.0]}]}
        instance.pending["m1"] = {"kind": "view", "id": 7}
        message = {
            "parent_header": {"msg_id": "m1"},
            "content": {
                "status": "ok",
                "user_expressions": {
                    "nvgui": {"status": "ok", "data": {"text/plain": repr(json.dumps(payload))}}
                },
            },
        }
        events = self._capture(instance.shell, message)
        self.assertEqual(events, [{"ev": "view", "req": 7, **payload}])


class BridgeImageTests(unittest.TestCase):
    def _make_bridge(self):
        instance = bridge.Bridge()
        self.addCleanup(shutil.rmtree, instance.plots, True)
        return instance

    def _capture(self, func, *args, **kwargs):
        buffer = io.StringIO()
        with mock.patch.object(sys, "stdout", buffer):
            func(*args, **kwargs)
        return [_strict_json_loads(line) for line in buffer.getvalue().splitlines()]

    def test_output_valid_list_svg(self):
        instance = self._make_bridge()
        events = self._capture(
            instance.output, 1, "display_data", {"data": {"image/svg+xml": ["<svg", "/>"]}}
        )
        self.assertEqual(len(events), 1)
        self.assertEqual(events[0]["ev"], "image")
        self.assertTrue(events[0]["path"].endswith(".svg"))
        with open(events[0]["path"], "rb") as file:
            self.assertEqual(file.read(), b"<svg/>")

    def test_output_valid_multiline_base64_png(self):
        instance = self._make_bridge()
        raw = b"\x89PNG\r\n\x1a\nhello-nvgui-image"
        encoded = base64.b64encode(raw).decode("ascii")
        multiline = encoded[:8] + "\n" + encoded[8:]
        events = self._capture(
            instance.output, 2, "display_data", {"data": {"image/png": multiline}}
        )
        self.assertEqual(len(events), 1)
        self.assertEqual(events[0]["ev"], "image")
        self.assertTrue(events[0]["path"].endswith(".png"))
        with open(events[0]["path"], "rb") as file:
            self.assertEqual(file.read(), raw)

    def test_output_invalid_images_emit_fallback_text(self):
        cases = (
            ("invalid_base64", {"image/png": "abc"}),
            ("non_ascii_base64", {"image/png": "ğüşiöç"}),
            ("int_png", {"image/png": 123}),
            ("int_list_svg", {"image/svg+xml": [123]}),
            ("mixed_list_svg", {"image/svg+xml": ["<svg/>", 123]}),
        )
        instance = self._make_bridge()
        for name, data in cases:
            with self.subTest(case=name):
                before = instance.images
                events = self._capture(instance.output, 3, "display_data", {"data": data})
                self.assertEqual(len(events), 1)
                self.assertEqual(events[0]["ev"], "text")
                self.assertEqual(events[0]["text"], "[resim çözülemedi]")
                self.assertIn("nb", events[0])
                self.assertEqual(instance.images, before)


class NvguiMplTests(unittest.TestCase):
    def setUp(self):
        self.tmpdir = tempfile.mkdtemp(prefix="nvgui-test-mpl-")
        self.addCleanup(shutil.rmtree, self.tmpdir, True)
        self.addCleanup(nvgui_mpl._figures.clear)

    def test_render_converts_non_finite_limits_to_none(self):
        axes = _FakeAxes((float("inf"), float("-inf")), (float("nan"), 3.5))
        figure = _FakeFigure([axes])
        with mock.patch.dict(os.environ, {"NVGUI_PLOT_DIR": self.tmpdir}):
            info = nvgui_mpl._render(1, figure)
        encoded = json.dumps(info, allow_nan=False)
        decoded = _strict_json_loads(encoded)
        self.assertEqual(decoded["axes"], [{"xlim": [None, None], "ylim": [None, 3.5]}])

    def test_scaled_log_overflow_and_non_finite_do_not_crash(self):
        py_axis = _FakeScaleAxis("log", overflow_as_inf=False)
        np_axis = _FakeScaleAxis("log", overflow_as_inf=True)
        with self.subTest(case="python_overflow"):
            self.assertEqual(nvgui_mpl._scaled(py_axis, (1.0, 10.0), 0.0, 1e-4), (1.0, 10.0))
        with self.subTest(case="inf_overflow"):
            self.assertEqual(nvgui_mpl._scaled(np_axis, (1.0, 10.0), 0.0, 1e-4), (1.0, 10.0))
        with self.subTest(case="underflow_to_zero"):
            self.assertEqual(nvgui_mpl._scaled(py_axis, (1.0, 10.0), -400.0, 1.0), (1.0, 10.0))
        with self.subTest(case="half_underflow"):
            self.assertEqual(nvgui_mpl._scaled(py_axis, (1.0, 1e100), -3.5, 1.0), (1.0, 1e100))
        with self.subTest(case="non_finite_input"):
            self.assertEqual(
                nvgui_mpl._scaled(py_axis, (0.0, float("inf")), 0.0, 2.0), (0.0, float("inf"))
            )
        with self.subTest(case="normal_log_zoom"):
            low, high = nvgui_mpl._scaled(py_axis, (1.0, 100.0), 0.0, 2.0)
            self.assertAlmostEqual(low, 10.0 ** 0.5)
            self.assertAlmostEqual(high, 10.0 ** 1.5)

    def test_view_returns_strict_json_and_handles_extreme_log_zoom(self):
        axes = _FakeAxes((1.0, 10.0), (1.0, 10.0), scale="log", overflow_as_inf=False)
        figure = _FakeFigure([axes])
        nvgui_mpl._figures[1] = (figure, [((1.0, 10.0), (1.0, 10.0))])
        with mock.patch.dict(os.environ, {"NVGUI_PLOT_DIR": self.tmpdir}):
            raw = nvgui_mpl.view(1, "move", dx=0.0, dy=0.0, factor=1e-6)
        decoded = _strict_json_loads(raw)
        self.assertEqual(decoded["axes"], [{"xlim": [1.0, 10.0], "ylim": [1.0, 10.0]}])

        with self.assertRaises(ValueError):
            nvgui_mpl.view(1, "move", dx=0.0, dy=0.0, factor=float("nan"))
        with self.assertRaises(ValueError):
            nvgui_mpl.view(1, "move", dx=0.0, dy=0.0, factor=float("inf"))


if __name__ == "__main__":
    unittest.main()
