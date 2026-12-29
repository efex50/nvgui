"""Neovim ile Jupyter çekirdeği arasında köprü: stdin/stdout üzerinde satır başına bir JSON.

Girdi:  execute{id,code} | view{req,fid,action,dx,dy,factor} | interrupt | restart | shutdown
Çıktı:  ready | stream | text | image | figure | clear | error | done | view | dead | fatal
Stdin kapanınca (Neovim ölünce) çekirdek de öldürülür.
"""

import ast
import base64
import binascii
import json
import math
import os
import shlex
import shutil
import signal
import subprocess
import sys
import tempfile

FIGURE = "application/vnd.nvgui.figure+json"


def _sanitize_json(value):
    if isinstance(value, float):
        return value if math.isfinite(value) else None
    if isinstance(value, dict):
        return {key: _sanitize_json(item) for key, item in value.items()}
    if isinstance(value, (list, tuple)):
        return [_sanitize_json(item) for item in value]
    return value


def emit(event, **fields):
    fields["ev"] = event
    try:
        encoded = json.dumps(fields, ensure_ascii=False, allow_nan=False)
    except ValueError:
        encoded = json.dumps(_sanitize_json(fields), ensure_ascii=False, allow_nan=False)
    sys.stdout.write(encoded + "\n")
    sys.stdout.flush()


try:
    import ipykernel  # noqa: F401
    import zmq
    from jupyter_client import KernelManager
    from jupyter_client.kernelspec import KernelSpec
except ImportError as error:
    command = f"{shlex.quote(sys.executable)} -m pip install jupyter_client ipykernel"
    if sys.prefix == sys.base_prefix:
        command = f"Fedora: sudo dnf install --setopt=install_weak_deps=False python3-ipykernel python3-jupyter-client · sanal ortam: {command}"
    emit("fatal", message=f"Jupyter desteklenmiyor: Python bağımlılığı eksik ({error.name}). Kurulum: {command}")
    sys.exit(2)


class Manager(KernelManager):
    """Sistemdeki kernelspec'ler yerine bu yorumlayıcıyı (seçilen ortamı) kullanır."""

    @property
    def kernel_spec(self):
        return KernelSpec(
            argv=[sys.executable, "-m", "ipykernel_launcher", "-f", "{connection_file}"],
            language="python",
            display_name="nvgui",
        )


class Bridge:
    def __init__(self):
        self.plots = tempfile.mkdtemp(prefix="nvgui-jupyter-")
        self.pending = {}
        self.images = 0
        self.manager = Manager()
        self.client = None

    def start(self):
        env = dict(os.environ)
        here = os.path.dirname(os.path.abspath(__file__))
        env["PYTHONPATH"] = os.pathsep.join(p for p in (here, env.get("PYTHONPATH")) if p)
        env["MPLBACKEND"] = "module://nvgui_mpl"
        env["NVGUI_PLOT_DIR"] = self.plots
        self.manager.start_kernel(env=env, stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        self.client = self.manager.client()
        self.client.start_channels()
        self.client.wait_for_ready(timeout=60)
        emit("ready")

    def stop(self):
        # Kapatma sürerken gelen sinyaller çekirdek temizliğini kesmesin.
        for number in (signal.SIGTERM, signal.SIGHUP):
            signal.signal(number, signal.SIG_IGN)
        client = self.client
        self.client = None
        try:
            if client:
                client.stop_channels()
            if self.manager.has_kernel:
                self.manager.shutdown_kernel(now=True)
        finally:
            shutil.rmtree(self.plots, ignore_errors=True)

    def abort(self, status):
        for request in self.pending.values():
            if request["kind"] == "execute":
                emit("done", id=request["id"], status=status)
        self.pending = {}

    def command(self, message):
        op = message.get("op")
        if op == "execute":
            msg_id = self.client.execute(str(message["code"]), allow_stdin=False, stop_on_error=True)
            self.pending[msg_id] = {"kind": "execute", "id": message["id"], "idle": False, "reply": None}
        elif op == "view":
            action = message["action"] if message.get("action") in ("move", "reset") else "move"
            call = "__import__('nvgui_mpl').view(%d, %r, %r, %r, %r)" % (
                int(message["fid"]),
                action,
                float(message.get("dx", 0)),
                float(message.get("dy", 0)),
                float(message.get("factor", 1)),
            )
            msg_id = self.client.execute(
                "", silent=True, store_history=False, user_expressions={"nvgui": call}
            )
            self.pending[msg_id] = {"kind": "view", "id": message["req"]}
        elif op == "interrupt":
            self.manager.interrupt_kernel()
        elif op == "restart":
            self.abort("aborted")
            self.manager.restart_kernel(now=True)
            self.client.wait_for_ready(timeout=60)
            emit("ready")
        elif op == "shutdown":
            raise SystemExit(0)

    def save_image(self, data, suffix, binary):
        if isinstance(data, list):
            if not all(isinstance(part, str) for part in data):
                return None
            raw = "".join(data)
        else:
            raw = data
        if not isinstance(raw, str):
            return None
        try:
            payload = base64.b64decode(raw) if binary else raw.encode()
        except (binascii.Error, ValueError):
            return None
        self.images += 1
        path = os.path.join(self.plots, f"output{self.images}.{suffix}")
        with open(path, "wb") as file:
            file.write(payload)
        return path

    def output(self, request_id, kind, content):
        """Ekran için bir ileti; `nb` alanı deftere yazılacak nbformat 4 çıktısıdır."""
        data = content["data"]
        record = {
            "output_type": "execute_result" if kind == "execute_result" else "display_data",
            "data": data,
            "metadata": content.get("metadata", {}),
        }
        if kind == "execute_result":
            record["execution_count"] = content["execution_count"]
        if FIGURE in data:
            figure = data[FIGURE]
            with open(figure["path"], "rb") as file:
                png = base64.b64encode(file.read()).decode("ascii")
            record["data"] = {"image/png": png, "text/plain": "<Figure>"}
            emit("figure", id=request_id, nb=json.dumps(record), **figure)
            return
        nb = json.dumps(record)
        for mime, suffix, binary in (
            ("image/png", "png", True),
            ("image/jpeg", "jpg", True),
            ("image/svg+xml", "svg", False),
        ):
            if mime in data:
                path = self.save_image(data[mime], suffix, binary)
                if path is None:
                    emit("text", id=request_id, text="[resim çözülemedi]", nb=nb)
                else:
                    emit("image", id=request_id, path=path, nb=nb)
                return
        text = data.get("text/plain", f"[{', '.join(data)} çıktısı]")
        emit("text", id=request_id, text=text, nb=nb)

    def iopub(self, message):
        msg_id = message.get("parent_header", {}).get("msg_id")
        request = self.pending.get(msg_id)
        if not request or request["kind"] != "execute":
            return
        kind, content = message["msg_type"], message["content"]
        ident = request["id"]
        if kind == "stream":
            emit("stream", id=ident, name=content["name"], text=content["text"])
        elif kind in ("execute_result", "display_data", "update_display_data"):
            self.output(ident, kind, content)
        elif kind == "clear_output":
            emit("clear", id=ident)
        elif kind == "error":
            fields = {key: content[key] for key in ("ename", "evalue", "traceback")}
            record = {"output_type": "error", **fields}
            emit("error", id=ident, nb=json.dumps(record), **fields)
        elif kind == "status" and content["execution_state"] == "idle":
            request["idle"] = True
            self.finish(msg_id)

    def shell(self, message):
        msg_id = message.get("parent_header", {}).get("msg_id")
        request = self.pending.get(msg_id)
        if not request:
            return
        content = message["content"]
        if request["kind"] == "view":
            del self.pending[msg_id]
            result = content.get("user_expressions", {}).get("nvgui", {})
            if content.get("status") == "ok" and result.get("status") == "ok":
                try:
                    value = ast.literal_eval(result["data"]["text/plain"])
                    payload = json.loads(value)
                    if not isinstance(payload, dict):
                        raise TypeError("geçersiz grafik yanıtı")
                    emit("view", req=request["id"], **payload)
                except (KeyError, SyntaxError, ValueError, TypeError) as error:
                    emit("view", req=request["id"], error=str(error))
            else:
                reason = result.get("evalue") or content.get("status")
                emit("view", req=request["id"], error=str(reason))
            return
        request["reply"] = content
        self.finish(msg_id)

    def finish(self, msg_id):
        request = self.pending[msg_id]
        if request["idle"] and request["reply"] is not None:
            reply = request["reply"]
            emit("done", id=request["id"], status=reply.get("status"), count=reply.get("execution_count"))
            del self.pending[msg_id]

    def run(self):
        poller = zmq.Poller()
        stdin = sys.stdin.fileno()
        poller.register(stdin, zmq.POLLIN)
        channels = (
            (self.client.iopub_channel, self.iopub),
            (self.client.shell_channel, self.shell),
        )
        for channel, _ in channels:
            poller.register(channel.socket, zmq.POLLIN)
        buffer = b""
        while True:
            ready = dict(poller.poll(500))
            # Önce çıktılar: yanıt, ait olduğu çıktıdan sonra işlensin.
            for channel, handle in channels:
                while channel.msg_ready():
                    handle(channel.get_msg(timeout=0))
            if stdin in ready:
                chunk = os.read(stdin, 65536)
                if not chunk:
                    return
                buffer += chunk
                *lines, buffer = buffer.split(b"\n")
                for line in lines:
                    try:
                        self.command(json.loads(line))
                    except (ValueError, KeyError, TypeError) as error:
                        emit("fatal", message=f"geçersiz istek: {error}")
            elif not ready and not self.manager.is_alive():
                self.abort("dead")
                emit("dead")
                return


def main():
    for number in (signal.SIGTERM, signal.SIGHUP):
        signal.signal(number, lambda *_: sys.exit(0))
    bridge = Bridge()
    try:
        bridge.start()
        bridge.run()
    except RuntimeError as error:
        emit("fatal", message=f"çekirdek başlatılamadı: {error}")
    finally:
        bridge.stop()


if __name__ == "__main__":
    main()
