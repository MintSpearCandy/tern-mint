-- Compare recorded versions only. No device is opened.
assert(mint.view, "This example requires interactive views")
local baseline = "2.4.1"
local samples = {{"01", "2.4.1", "2.4.1"}, {"02", "2.4.1", "2.3.9"}, {"03", "2.4.0", "2.4.1"}}
local changes, summary = {}, {}
for _, sample in ipairs(samples) do
    local board, a, b = table.unpack(sample)
    local slots = {}
    if a ~= baseline then table.insert(slots, "A") end
    if b ~= baseline then table.insert(slots, "B") end
    if #slots > 0 then
        changes[board] = table.concat(slots, ", ")
        table.insert(summary, board .. " " .. changes[board])
    end
end

local onlyChanges, expanded = false, nil
for turn = 1, 4 do
    local nodes = {}
    local function row(key, label, action, caption)
        local children = {{kind="text", key="label_" .. key, text=label}}
        if turn < 4 then
            table.insert(children, {kind="button", key=action, text=caption})
        end
        table.insert(nodes, {kind="row", key=key, children=children})
    end
    row("base", "Baseline " .. baseline, "filter", onlyChanges and "Show all" or "Differences")
    for _, sample in ipairs(samples) do
        local board, a, b = table.unpack(sample)
        if onlyChanges and not changes[board] then continue end
        local state = changes[board] and "Check " .. changes[board] or "Matches"
        row("board" .. board, "Board " .. board .. " · " .. state, "toggle" .. board,
            board == expanded and "Collapse" or "Expand")
        if board == expanded then
            table.insert(nodes, {kind="text", key="slots" .. board, text="A   " .. a .. "     B   " .. b})
        end
    end
    local answer = mint.view(nodes)
    if answer.event == "finish" then break end
    if answer.key == "filter" then
        onlyChanges = not onlyChanges
    else
        local selected = string.sub(answer.key, 7)
        expanded = if expanded == selected then nil else selected
    end
end
return "Check slots: " .. table.concat(summary, ", ")
