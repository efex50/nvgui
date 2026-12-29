"""`.ipynb` <-> hücreli metin. Yalnız standart kütüphane; stdin'den bir JSON istek.

Metinde her hücre `# %%` (kod), `# %% [markdown]` ya da `# %% [raw]` satırıyla başlar;
markdown ve raw satırları `# ` ile yorumlanır. Yazarken değişmeyen her alan korunur.
"""

import difflib
import json
import os
import re
import stat
import sys
import tempfile
import uuid

HEADER = re.compile(r"^# ?%%(.*)$")
KIND = re.compile(r"^\[(code|markdown|md|raw)\]\s*")
# Kaynağın içindeki işaretçiye benzeyen satırlar `\` ile kaçışlanır.
LOOKALIKE = re.compile(r"^(# ?)(\\*)%%")


class Invalid(Exception):
    pass


def load(raw):
    try:
        notebook = json.loads(raw)
    except ValueError as error:
        raise Invalid(f"bozuk JSON: {error}") from None
    if not isinstance(notebook, dict) or notebook.get("nbformat") != 4:
        raise Invalid("yalnızca nbformat 4 desteklenir")
    cells = notebook.get("cells")
    if not isinstance(cells, list):
        raise Invalid("'cells' listesi yok")
    for cell in cells:
        if not isinstance(cell, dict) or cell.get("cell_type") not in ("code", "markdown", "raw"):
            raise Invalid("geçersiz hücre")
        source = cell.get("source")
        if not isinstance(source, str) and not (
            isinstance(source, list) and all(isinstance(line, str) for line in source)
        ):
            raise Invalid("geçersiz hücre kaynağı")
    return notebook


def source_of(cell):
    return "".join(cell["source"])


def title_of(cell):
    metadata = cell.get("metadata")
    title = metadata.get("title") if isinstance(metadata, dict) else None
    return title if isinstance(title, str) and "\n" not in title else ""


def to_text(notebook):
    lines = []
    for cell in notebook["cells"]:
        kind = cell["cell_type"]
        header = "# %%" if kind == "code" else f"# %% [{kind}]"
        title = title_of(cell)
        if kind == "code" and KIND.match(title.lstrip()):
            header = "# %% [code]"
        lines.append(f"{header} {title}" if title else header)
        for line in source_of(cell).split("\n"):
            if kind != "code":
                line = f"# {line}" if line else "#"
            lines.append(LOOKALIKE.sub(r"\1\2\\%%", line))
    return "\n".join(lines)


def parse(text):
    cells = []
    current = None
    for line in text.split("\n") if text else []:
        header = HEADER.match(line)
        if header:
            rest = (header.group(1) or "").strip()
            kind = KIND.match(rest)
            name = "code"
            if kind:
                tag = kind.group(1)
                name = "code" if tag == "code" else ("raw" if tag == "raw" else "markdown")
                rest = rest[kind.end() :]
            current = {"type": name, "title": rest, "lines": []}
            cells.append(current)
            continue
        if current is None:
            if not line.strip():
                continue
            current = {"type": "code", "title": "", "lines": []}
            cells.append(current)
        match = LOOKALIKE.match(line)
        if match and match.group(2):
            line = match.group(1) + match.group(2)[1:] + line[match.end(2) :]
        if current["type"] != "code":
            if line.startswith("# "):
                line = line[2:]
            elif line == "#":
                line = ""
        current["lines"].append(line)
    for cell in cells:
        cell["source"] = "\n".join(cell.pop("lines"))
    return cells


def align(old_keys, new_keys, rows, columns):
    """Sırayı bozmadan, aynı türden hücreleri toplam benzerliği en yüksek biçimde eşler."""
    # Çok büyük yeniden yazımda benzerlik hesabı pahalı; sırayla eşlenir.
    if len(rows) * len(columns) > 2500:
        return [(i, j) for i, j in zip(rows, columns) if old_keys[i][0] == new_keys[j][0]]
    best = [[(0.0, []) for _ in range(len(columns) + 1)] for _ in range(len(rows) + 1)]
    for a, i in enumerate(rows, 1):
        for b, j in enumerate(columns, 1):
            options = [best[a - 1][b], best[a][b - 1]]
            if old_keys[i][0] == new_keys[j][0]:
                ratio = difflib.SequenceMatcher(a=old_keys[i][1], b=new_keys[j][1], autojunk=False).ratio()
                score, pairs = best[a - 1][b - 1]
                options.append((score + 0.05 + ratio, pairs + [(i, j)]))
            best[a][b] = max(options, key=lambda option: option[0])
    return best[-1][-1][1]


def match_cells(old, new):
    """Her yeni hücre için eski karşılığını (ya da None) bulur."""
    old_keys = [(c["cell_type"], source_of(c)) for c in old]
    new_keys = [(c["type"], c["source"]) for c in new]
    result = [None] * len(new)
    used = set()
    matcher = difflib.SequenceMatcher(a=old_keys, b=new_keys, autojunk=False)
    opcodes = matcher.get_opcodes()
    for tag, i1, i2, j1, _ in opcodes:
        if tag == "equal":
            for offset in range(i2 - i1):
                result[j1 + offset] = i1 + offset
                used.add(i1 + offset)
    # Taşınan hücreler.
    for j, key in enumerate(new_keys):
        if result[j] is None:
            found = next((i for i, k in enumerate(old_keys) if k == key and i not in used), None)
            if found is not None:
                result[j] = found
                used.add(found)
    # Düzenlenen hücreler: aynı değişiklik bloğunda.
    for tag, i1, i2, j1, j2 in opcodes:
        if tag != "replace":
            continue
        rows = [i for i in range(i1, i2) if i not in used]
        columns = [j for j in range(j1, j2) if result[j] is None]
        for i, j in align(old_keys, new_keys, rows, columns):
            result[j] = i
            used.add(i)
    return [None if i is None else old[i] for i in result]


def lines_of(value):
    return value.splitlines(True) if isinstance(value, str) else value


def output_of(item):
    """Lua'dan gelen kayıt: akış parçası ya da çekirdeğin nbformat çıktısı (JSON metni)."""
    if "json" not in item:
        return {"name": item["name"], "output_type": "stream", "text": lines_of(item["text"])}
    output = json.loads(item["json"])
    for mime, value in output.get("data", {}).items():
        if mime.startswith("text/") or mime == "image/svg+xml":
            output["data"][mime] = lines_of(value)
    return output


def saved_outputs(notebook):
    return [
        {"index": index, "count": cell.get("execution_count"), "outputs": cell["outputs"]}
        for index, cell in enumerate(notebook["cells"])
        if cell["cell_type"] == "code" and isinstance(cell.get("outputs"), list) and cell["outputs"]
    ]


def merge(notebook, text, results):
    new = parse(text)
    old = notebook["cells"]
    with_ids = notebook.get("nbformat_minor", 0) >= 5
    cells = []
    for wanted, cell in zip(new, match_cells(old, new)):
        if cell is None:
            cell = {"cell_type": wanted["type"]}
            if wanted["type"] == "code":
                cell["execution_count"] = None
                cell["outputs"] = []
            if with_ids:
                cell["id"] = uuid.uuid4().hex[:8]
            cell["metadata"] = {}
            cell["source"] = wanted["source"].splitlines(True)
        else:
            cell = dict(cell)
            if source_of(cell) != wanted["source"]:
                as_list = isinstance(cell["source"], list)
                cell["source"] = wanted["source"].splitlines(True) if as_list else wanted["source"]
        if wanted["title"] != title_of(cell):
            metadata = dict(cell.get("metadata") or {})
            if wanted["title"]:
                metadata["title"] = wanted["title"]
            else:
                metadata.pop("title", None)
            cell["metadata"] = metadata
        cells.append(cell)
    # Bu oturumda çalıştırılan hücreler; diğerlerinin çıktıları olduğu gibi kalır.
    for result in results:
        index = result["index"]
        if 0 <= index < len(cells) and cells[index]["cell_type"] == "code":
            cells[index]["outputs"] = [output_of(item) for item in result["outputs"]]
            cells[index]["execution_count"] = result.get("count")
    notebook["cells"] = cells
    return notebook


def empty():
    return {"cells": [], "metadata": {}, "nbformat": 4, "nbformat_minor": 5}


def read_file(path):
    try:
        with open(path, encoding="utf-8", newline="") as file:
            return file.read()
    except FileNotFoundError:
        return None
    except UnicodeDecodeError:
        raise Invalid("dosya UTF-8 değil") from None


def write(request):
    path = os.path.realpath(request["path"])
    current = read_file(path)
    if current:
        # Bozuk bir defterin üstüne hiçbir koşulda yazılmaz.
        load(current)
    expect = request.get("expect")
    if not request.get("force"):
        if expect is not None and current is not None and current != expect:
            raise Invalid("dosya diskte değişmiş (:w! ile üzerine yazılır)")
        if expect is None and current:
            raise Invalid("dosya zaten var (:w! ile üzerine yazılır)")
    template = request.get("template") or current
    notebook = merge(load(template) if template else empty(), request["text"], request.get("results") or [])
    indent = re.match(r'\{\r?\n( +)"', template or "")
    raw = json.dumps(notebook, ensure_ascii=False, indent=len(indent.group(1)) if indent else 1) + "\n"
    descriptor, temporary = tempfile.mkstemp(prefix=".nvgui-", suffix=".ipynb", dir=os.path.dirname(path))
    try:
        with os.fdopen(descriptor, "w", encoding="utf-8", newline="") as file:
            file.write(raw)
        if current is not None:
            os.chmod(temporary, stat.S_IMODE(os.stat(path).st_mode))
        else:
            mask = os.umask(0)
            os.umask(mask)
            os.chmod(temporary, 0o666 & ~mask)
        os.replace(temporary, path)
    finally:
        if os.path.exists(temporary):
            os.unlink(temporary)
    return {"raw": raw}


def main():
    request = json.loads(sys.stdin.buffer.read())
    try:
        if request["op"] == "read":
            raw = read_file(request["path"])
            if not raw:
                result = {"raw": None, "text": ""}
            else:
                notebook = load(raw)
                result = {"raw": raw, "text": to_text(notebook), "outputs": saved_outputs(notebook)}
        else:
            result = write(request)
        result["ok"] = True
    except (Invalid, OSError) as error:
        result = {"ok": False, "error": str(error)}
    sys.stdout.write(json.dumps(result))


if __name__ == "__main__":
    main()
