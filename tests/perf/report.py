#!/usr/bin/env python3
"""tests/perf/results/*.json → docs/PERFORMANCE.md içindeki tablolar."""
import json
from pathlib import Path

ROOT = Path(__file__).resolve().parents[2]
BEGIN, END = "<!-- olcum-basi -->", "<!-- olcum-sonu -->"


def table(head, rows):
    lines = ["| " + " | ".join(head) + " |", "|" + "---|" * len(head)]
    lines += ["| " + " | ".join(str(c) for c in row) + " |" for row in rows]
    return "\n".join(lines)


def spread(s):
    return "-" if not s else f"{s['p50']} / {s['p95']} / {s['p99']} / {s['max']}"


def cpu(processes):
    return ", ".join(f"{n} {v['cpu_percent']}" for n, v in processes.items())


def rss(processes):
    return ", ".join(f"{n} {v['rss_mib']}" for n, v in processes.items())


def video(d):
    rows = []
    for clip, modes in d["videolar"].items():
        for mode, m in modes.items():
            rows.append(
                [
                    clip,
                    "mpv tek" if mode == "mpv_tek" else "nvgui içinde",
                    m["atilan_kare"],
                    m["cozucu_atilan_kare"],
                    m["hwdec"],
                    spread(m["kare_araligi_ms"]),
                    cpu(m["surecler"]),
                    rss(m["surecler"]),
                ]
            )
    head = ["video", "kip", "atılan kare", "çözücü atılan", "hwdec", "kare aralığı ms (p50/p95/p99/en büyük)", "CPU %", "RSS MiB"]
    return f"### Video ({d['olcum_sn']:.0f} sn'lik pencere)\n\n" + table(head, rows)


def remote(d):
    head = ["tek yön gecikme", "açılış ms", "tuş→ekran ms (p50/p95/p99/en büyük)", "ekran okuma ms", "boşta B/sn", "tuş başına B", "kaydırmada B/sn"]
    rows = [
        [k, v["acilis_ms"], spread(v["tus_ekran_ms"]), v["ekran_okuma_ms"], v["bosta_bayt_sn"], v["tus_basina_bayt"], v["kaydirma_bayt_sn"]]
        for k, v in d["gecikmeler"].items()
    ]
    return "### Uzak oturum (sunucudan istemciye)\n\n" + table(head, rows)


def startup(d):
    head = ["ölçü", "ms (p50/p95/p99/en büyük)"]
    rows = [
        ["süreç başlatma → ekranda yazı", spread(d["ekranda_icerik_ms"])],
        ["oturum kurulumu → ilk çizim (nvgui günlüğü)", spread(d["oturum_ilk_cizim_ms"])],
    ]
    return "### Yerel açılış\n\n" + table(head, rows) + f"\n\nİlk satır ekran okumayı (~{d['ekran_okuma_ms']} ms) içerir."


def scroll(d):
    head = ["kare aralığı ms (p50/p95/p99/en büyük)", "kare başına nvgui CPU ms", "CPU %", "RSS MiB"]
    row = [spread(d["kare_araligi_ms"]), d["kare_basina_nvgui_cpu_ms"], cpu(d["surecler"]), rss(d["surecler"])]
    return "### Sürekli kaydırma (üç pencere, 16 ms'de bir `<C-e>`)\n\n" + table(head, [row])


def main():
    sections = []
    for name, render in [("video", video), ("scroll", scroll), ("startup", startup), ("remote", remote)]:
        path = ROOT / "tests/perf/results" / f"{name}.json"
        if path.exists():
            data = json.loads(path.read_text())
            load = data["ortam"]["yuk_ortalamasi"]
            sections.append(render(data) + f"\n\nÖlçüm anındaki yük ortalaması: {load} ({data['ortam']['cpu']} çekirdek).")
    doc = ROOT / "docs/PERFORMANCE.md"
    text = doc.read_text()
    head, rest = text.split(BEGIN, 1)
    tail = rest.split(END, 1)[1]
    doc.write_text(head + BEGIN + "\n" + "\n\n".join(sections) + "\n" + END + tail)


if __name__ == "__main__":
    main()
