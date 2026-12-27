# Mint Luau action generator

Build with `cargo build --locked`, test with `cargo test --locked`. Give
`target/debug/mint-luau.exe` a trusted UTF-8 source file. It emits one JSON
array of steps after successful completion. It never opens a terminal or
sends input. The Python runner resolves targets, previews and verifies the
plan before dispatch.

~~~lua
for i = 1, 2 do
    mint.send("echo check-" .. i, true)
end
mint.snippet("status", true)
mint.capture()
~~~

Omitting the second argument leaves Enter off. Each payload accepts up to
1024 UTF-8 bytes without control characters. The generator caps source at
64 KiB, steps at 32, VM memory at 8 MiB and checks a 500 ms deadline at VM
interrupt points. These are guardrails for local scripts. They do not
establish an OS security boundary or stop long native calls. No project
file is loaded automatically.
