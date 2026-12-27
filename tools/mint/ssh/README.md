# Mint SSH and SFTP

A standalone Windows pilot. Each launch opens a new russh transport. The
network process is mint-ssh.exe. Use on approved endpoints only. This tool
does not require installation of a daemon on the device. No jump hosts,
forwarding, password auth, or pooling. Interactive mode requests a remote
PTY and propagates size changes. Test console key mapping with the target
shell before relying on it.

From this folder, run `cargo build --locked`. Use a private, trusted JSON
file outside any checkout. A catalog is executable configuration. Never
accept one from a cloned project. Obtain the server's SHA256 fingerprint
through a separate trusted channel. A missing or changed pin fails closed.
Use an absolute local OpenSSH Ed25519 private key path. Set prompt to true
for an encrypted key in an interactive console.

~~~json
[{
  "id": "board1",
  "group": "test/boards",
  "host": "board.example.invalid",
  "port": 22,
  "user": "developer",
  "fingerprint": "SHA256:REPLACE_WITH_THE_CONFIRMED_FINGERPRINT",
  "identity": "C:/Keys/board_ed25519",
  "prompt": true,
  "tasks": { "build": "cd src && make" }
}]
~~~

~~~powershell
$client = './target/debug/mint-ssh.exe'
& $client C:/Private/devices.json
& $client C:/Private/devices.json board1 shell
& $client C:/Private/devices.json board1 run build
& $client C:/Private/devices.json board1 ls src
& $client C:/Private/devices.json board1 put sample.c src/sample.c
& $client C:/Private/devices.json board1 get src/result.log local.log
~~~

Only an explicit run sends a named command. The remote shell interprets the
exact trusted command. Neither task arguments nor secrets are substituted.
Transfers require a new destination. If interrupted, check for a partial
file before retrying. A lost connection does not guarantee a remote task
stopped. There is no automatic command replay.

To open a dedicated block, add an entry to the trusted project tasks array.
Use the absolute path to the client from your own build or checked package.

~~~json
{"name":"build-board1","program":"C:/Mint/tools/mint/ssh/target/debug/mint-ssh.exe","args":["C:/Private/devices.json","board1","run","build"]}
~~~

Run `uv run check.py target/debug/mint-ssh.exe --desktop ../../..` for
local tests. The temporary servers only bind to loopback. They use fresh
keys and separate ports. This checks a PTY via a pipe, status and stream
delivery, host rejection, safe SFTP creation, the project task path, and
16 simultaneous transports. It does not measure desktop rendering or
physical network latency.
