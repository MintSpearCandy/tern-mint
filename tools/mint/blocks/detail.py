# mint-tool: rpc-v1
"""Compare three recorded pairs of versions without accessing a device."""
import mint_run as run

baseline = "2.4.1"
samples = [("01", "2.4.1", "2.4.1"), ("02", "2.4.1", "2.3.9"), ("03", "2.4.0", "2.4.1")]
changes = {board: ", ".join(k for k, v in (("A", a), ("B", b)) if v != baseline)
           for board, a, b in samples}
only_changes = False
expanded = None

for turn in range(4):
    nodes = []

    def row(key, label, action, caption):
        children = [dict(kind="text", key="label_" + key, text=label)]
        if turn < 3:
            children.append(dict(kind="button", key=action, text=caption))
        nodes.append(dict(kind="row", key=key, children=children))

    row("base", "Baseline " + baseline, "filter", "Show all" if only_changes else "Differences")
    for board, a, b in samples:
        if only_changes and not changes[board]:
            continue
        state = "Check " + changes[board] if changes[board] else "Matches"
        row("board" + board, f"Board {board} · {state}", "toggle" + board,
            "Collapse" if board == expanded else "Expand")
        if board == expanded:
            nodes.append(dict(kind="text", key="slots" + board, text=f"A   {a}     B   {b}"))
    answer = run.view(nodes)
    if answer["event"] == "finish":
        break
    if answer["key"] == "filter":
        only_changes = not only_changes
    else:
        selected = answer["key"].removeprefix("toggle")
        expanded = None if expanded == selected else selected

run.result("Check slots: " + ", ".join(k + " " + v for k, v in changes.items() if v))
