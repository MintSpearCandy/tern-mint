"""Small synchronous Python API for a reviewed Mint interactive tool.

Only the child bootstrap owns stdin/stdout. Tool code imports mint_run after
the host accepts the handshake. No terminal or connection API is exposed.
"""

import hashlib
import json
import os
import sys
from pathlib import Path

_reader = _writer = None
_serial = 0
run_id = None
ui_language = "en"
_display_version = None
_choose_version = None
_form_version = None
_view_version = None


def _call(method, **params):
    global _serial
    if not _reader:
        raise RuntimeError("Open this definition through the Mint tool chooser.")
    _serial += 1
    message = {"jsonrpc": "2.0", "id": _serial, "method": method, "params": params}
    line = json.dumps(message, ensure_ascii=False, allow_nan=False).encode() + b"\n"
    if len(line) > 4096:
        raise ValueError("Message exceeds 4096 bytes.")
    _writer.write(line)
    _writer.flush()
    line = _reader.readline(4097)
    if len(line) > 4096 or not line.endswith(b"\n"):
        raise EOFError("Mint run closed.")
    reply = json.loads(line.decode("utf-8"))
    if method == "run.view" and (not isinstance(reply, dict)
            or set(reply) != {"jsonrpc", "id", "result"} or type(reply["id"]) is not int):
        raise ValueError("Unexpected view reply.")
    if reply.get("jsonrpc") != "2.0" or reply.get("id") != _serial:
        raise ValueError("Unexpected reply.")
    return reply["result"]


def progress(percent: int) -> None:
    """Publish the latest percentage (integer 0 to 100)."""
    _call("run.progress", percent=percent)


def ask(question: str) -> bool:
    """Ask for a decision within this tool. This never changes permissions."""
    return _call("run.ask", question=question)


def choose(question: str, labels: list[str]) -> str:
    """Return one of the 2–6 displayed labels. Cancelling ends this run."""
    if type(_choose_version) is not int or _choose_version != 1:
        raise RuntimeError("This Mint host does not support named choices.")
    answer = _call("run.choose", question=question, labels=labels)
    if not isinstance(answer, str) or answer not in labels:
        raise ValueError("Unexpected choice.")
    return answer


def form(title: str, fields: list[dict]) -> dict:
    """Wait for one Apply (all selected values keyed by field ID) or Finish."""
    if type(_form_version) is not int or _form_version != 1:
        raise RuntimeError("This Mint host does not support forms.")
    answer = _call("run.form", title=title, fields=fields)
    if answer == {"event": "finish"}:
        return answer
    if (not isinstance(answer, dict) or set(answer) != {"event", "values"}
            or answer["event"] != "apply" or not isinstance(answer["values"], dict)):
        raise ValueError("Unexpected form answer.")
    values = answer["values"]
    if (len(values) != len(fields) or set(values) != {f["id"] for f in fields}
            or any(values[f["id"]] not in f["choices"] for f in fields)):
        raise ValueError("Unexpected form values.")
    return answer


def view(nodes: list[dict]) -> dict:
    """Wait for one current button click or the host's Finish action."""
    if type(_view_version) is not int or _view_version != 1:
        raise RuntimeError("This Mint host does not support interactive views.")
    answer = _call("run.view", nodes=nodes)
    if answer == {"event": "finish"}:
        return answer
    if (isinstance(answer, dict) and set(answer) == {"event", "key"}
            and answer["event"] == "click" and isinstance(answer["key"], str)
            and any(n["kind"] == "button" and n["key"] == answer["key"]
                    for row in nodes for n in row.get("children", [row]))):
        return answer
    raise ValueError("Unexpected view answer.")


def _display(**data):
    if _display_version != 1:
        raise RuntimeError("This Mint host does not support tool displays.")
    _call("run.display", **data)


def table(columns: list[str], rows: list[list[str]]) -> None:
    """Replace the read-only table (1–4 columns, 1–10 rows)."""
    _display(columns=columns, rows=rows)


def trend(label: str, points: list[float]) -> None:
    """Replace one trend with 2–64 equally spaced numeric samples."""
    _display(label=label, points=points)


def log(line: str) -> None:
    """Append one printable line. The host keeps the last eight."""
    _display(line=line)


def result(text: str) -> None:
    """Submit one short, public, single-line result before exiting."""
    _call("run.result", text=text)


def propose(reference: str, values: dict[str, str]) -> None:
    """Offer a saved snippet for human review. This never sends input."""
    def unique(pairs):
        data = dict(pairs)
        if len(pairs) != len(data):
            raise ValueError("Duplicate field.")
        return data

    if not isinstance(reference, str) or len(reference.encode()) > 4096:
        raise ValueError("Invalid reference.")
    data = json.loads(reference, object_pairs_hook=unique)
    if (type(data) is not dict or set(data) != {"v", "action", "args"}
            or type(data["v"]) is not int or data["v"] != 1
            or type(data["action"]) is not str or len(data["action"]) != 64
            or any(c not in "0123456789abcdef" for c in data["action"])
            or type(data["args"]) is not list or len(data["args"]) > 8
            or type(values) is not dict):
        raise ValueError("Expected a version 1 snippet reference.")
    keys = []
    for item in data["args"]:
        if (type(item) is not list or len(item) != 2 or item[1] != ""
                or type(item[0]) is not str or not item[0] or len(item[0]) > 64
                or not all(c.isalnum() or c in "_.-" for c in item[0]) or item[0] in keys):
            raise ValueError("Expected unique empty snippet parameters.")
        keys.append(item[0])
    if set(keys) != set(values) or any(type(v) is not str or not v.strip() or not v.isprintable()
                                      for v in values.values()):
        raise ValueError("Fill each parameter with a short single-line value.")
    data["args"] = [[k, values[k]] for k in keys]
    payload = "mint-action:" + json.dumps(data, ensure_ascii=False, separators=(",", ":"))
    if len(payload) > 512 or len(json.dumps(payload, ensure_ascii=False).encode()) > 3900:
        raise ValueError("Suggestion exceeds the interactive result limit.")
    result(payload)


def _main():
    global _reader, _writer, run_id, _display_version, _choose_version, _form_version, _view_version, ui_language
    # Hold the private reply pipe on a non-inheritable descriptor. Programs
    # started by the tool should see EOF instead of consuming an SDK reply.
    _reader = os.fdopen(os.dup(0), "rb")
    with open(os.devnull, "rb") as empty:
        os.dup2(empty.fileno(), 0)
    if os.name == "nt":
        import ctypes
        import msvcrt

        handle = ctypes.c_void_p(msvcrt.get_osfhandle(0))
        if not ctypes.windll.kernel32.SetStdHandle(-10, handle):  # STD_INPUT_HANDLE
            raise ctypes.WinError()
    _writer = sys.stdout.buffer
    sys.stdout = sys.stderr
    sys.stdin = None
    methods = ["run.progress", "run.ask", "run.result"]
    grant = _call("run.hello", version=1, capabilities=methods)
    if grant["version"] != 1 or grant["capabilities"] != methods:
        raise ValueError("Unsupported host.")
    _display_version = grant.get("display_version")
    _choose_version = grant.get("choose_version")
    _form_version = grant.get("form_version")
    _view_version = grant.get("view_version")
    run_id = grant["run_id"]
    locale = grant.get("ui_language")
    ui_language = locale if locale in ("zh-Hans", "zh-Hant") else "en"
    sys.argv = sys.argv[1:]
    path = Path(sys.argv[0])
    with path.open("rb") as stream:
        source = stream.read(1024 * 1024 + 1)
    if len(source) > 1024 * 1024 or hashlib.sha256(source).hexdigest() != grant["sha256"]:
        raise ValueError("Script changed.")
    # Compile the exact bytes verified above. Never add the project to sys.path.
    sys.modules["mint_run"] = sys.modules[__name__]
    exec(compile(source, str(path), "exec", dont_inherit=True),
         {"__name__": "__main__", "__file__": str(path), "__package__": None})


if __name__ == "__main__":
    _main()
