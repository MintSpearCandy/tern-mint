-- All state is local to this invocation.
local values = {}
local low, high = math.huge, -math.huge
for digits in string.gmatch(mint.args[1], "%d+") do
    local n = tonumber(digits)
    table.insert(values, n)
    low, high = math.min(low, n), math.max(high, n)
end
if mint.trend then
    mint.trend("Sample values", values)
    mint.table({"Statistic", "Reading"}, {{"Low", tostring(low)}, {"High", tostring(high)}})
    mint.log("Range calculated")
end
mint.progress(50)
local result = string.format("Range %d to %d", low, high)
if mint.ask("Include the difference between the largest and smallest readings?") then
    result ..= string.format(" (difference %d)", high - low)
end
mint.progress(100)
return result
