#!/usr/bin/env python3
"""Terminal UI smoke test: a fake model (local HTTP, fake key, no network)
asks for a shell command; the UI must show the approval question, run the
command only after `y` (and never after `n`, telling the model), show the
final answer, and quit on /quit. Ctrl+G must edit the input in $EDITOR.
Runs inline and with --fullscreen.

Usage: scripts/tui-smoke.py [path/to/odin]   (default: target/debug/odin)
Exit code 0 on success. macOS and Linux (needs a pseudo-terminal).
"""
import fcntl, http.server, json, os, pty, re, select, signal, struct, sys, tempfile, termios, threading, time

ODIN = os.path.abspath(sys.argv[1] if len(sys.argv) > 1 else "target/debug/odin")


def sse(events):
    return "".join(f"event: {e['type']}\ndata: {json.dumps(e)}\n\n" for e in events)


def message(block, stop):
    events = [{"type": "message_start", "message": {"id": "m", "type": "message", "role": "assistant",
               "model": "claude-opus-5-5", "content": [], "stop_reason": None,
               "usage": {"input_tokens": 10, "output_tokens": 1}}}]
    kind, value = block
    if kind == "text":
        start, delta = {"type": "text", "text": ""}, {"type": "text_delta", "text": value}
    else:
        start = {"type": "tool_use", "id": "t1", "name": "bash", "input": {}}
        delta = {"type": "input_json_delta", "partial_json": json.dumps({"command": value})}
    events += [{"type": "content_block_start", "index": 0, "content_block": start},
               {"type": "content_block_delta", "index": 0, "delta": delta},
               {"type": "content_block_stop", "index": 0},
               {"type": "message_delta", "delta": {"stop_reason": stop}, "usage": {"output_tokens": 5}},
               {"type": "message_stop"}]
    return sse(events)


ANSWERS = []
BODIES = []


class Fake(http.server.BaseHTTPRequestHandler):
    def do_POST(self):
        BODIES.append(self.rfile.read(int(self.headers["content-length"])).decode())
        body = ANSWERS.pop(0) if ANSWERS else message(("text", "extra"), "end_turn")
        self.send_response(200)
        self.send_header("content-type", "text/event-stream")
        self.end_headers()
        self.wfile.write(body.encode())

    def log_message(self, *args):
        pass


def scenario(server, key, extra, editor=None):
    ANSWERS[:] = [message(("tool", "touch approved-file"), "tool_use"), message(("text", "FINAL-ANSWER-SHOWN"), "end_turn")]
    BODIES.clear()
    with tempfile.TemporaryDirectory() as work, tempfile.TemporaryDirectory() as data:
        env = dict(os.environ, XDG_DATA_HOME=data, XDG_CONFIG_HOME=os.path.join(data, "config"), ANTHROPIC_API_KEY="fake-key")
        env.pop("VISUAL", None)
        if editor:
            # A fake editor: appends to what Odin wrote, after a pause.
            script = os.path.join(data, "fake-editor")
            with open(script, "w") as f:
                f.write('#!/bin/sh\ncp "$1" "$0.seen"\nsleep 1\nprintf "%s+edited\\n" "$(cat "$1")" > "$1"\ntouch "$0.done"\n')
            os.chmod(script, 0o700)
            env["EDITOR"] = script
        pid, fd = pty.fork()
        if pid == 0:
            os.execve(ODIN, [ODIN, "-C", work, "--no-log", "--sandbox", "off", "--provider", "anthropic",
                             "--base-url", f"http://127.0.0.1:{server.server_address[1]}", *extra], env)
        fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 40, 100, 0, 0))
        output = bytearray()

        def pump(seconds):
            end = time.time() + seconds
            while time.time() < end:
                ready, _, _ = select.select([fd], [], [], 0.1)
                if not ready:
                    continue
                try:
                    chunk = os.read(fd, 65536)
                except OSError:
                    return
                output.extend(chunk)
                # Answer the terminal queries a real terminal would.
                if b"\x1b[6n" in chunk:
                    os.write(fd, b"\x1b[1;1R")
                if b"\x1b[?u" in chunk:
                    os.write(fd, b"\x1b[?0u")
                if b"\x1b[c" in chunk:
                    os.write(fd, b"\x1b[?62c")

        def text():
            return re.sub(rb"\x1b\[[0-9;?<>]*[a-zA-Z]", b"", bytes(output)).decode(errors="replace")

        def wait_exit(seconds=10):
            end = time.time() + seconds
            while time.time() < end:
                done, _ = os.waitpid(pid, os.WNOHANG)
                if done:
                    return done
                pump(0.1)
            return 0

        def pump_until(done, seconds=10):
            # Waits for a condition instead of a fixed time, so a loaded
            # machine (right after a build) does not fail the check.
            end = time.time() + seconds
            while time.time() < end and not done():
                pump(0.1)

        question = "Use the ANTHROPIC_API_KEY from your environment?"
        pump_until(lambda: question in text())
        asked = question in text()
        os.write(fd, b"y\r")
        keys = os.path.join(data, "config", "odin", "approved-keys.json")
        pump_until(lambda: os.path.exists(keys))
        pump(0.5)
        approved = (os.path.exists(keys) and "fake-key" not in open(keys).read()
                    and os.stat(keys).st_mode & 0o777 == 0o600)
        if editor:
            os.write(fd, b"draft\x07")  # Ctrl+G
            pump(0.3)
            pump(1.5)
            os.write(fd, b"X\r")
            pump_until(lambda: BODIES and "draft+editedX" in BODIES[0])
            sent = BODIES[0] if BODIES else ""
            checks = {"env key approval asked and saved": asked and approved,
                      "editor text sent": "draft+editedX" in sent}
            if not checks["editor text sent"]:
                print(text()[-600:], sent[-300:])
            os.write(fd, b"\x03" if not BODIES else b"y")
            pump(2)
            for mark in (".seen", ".done"):
                if os.path.exists(script + mark):
                    os.remove(script + mark)
            os.write(fd, b"/transcript\r")
            pump_until(lambda: os.path.exists(script + ".done"))
            pump(0.3)
            seen = open(script + ".seen").read() if os.path.exists(script + ".seen") else ""
            checks["/transcript opens the transcript"] = "draft+editedX" in seen and "\x1b" not in seen
            if not checks["/transcript opens the transcript"]:
                print(repr(seen[-400:]), repr(text()[-400:]))
            os.write(fd, b"/quit\r")
            quit_pid = wait_exit()
            checks["quit on /quit"] = quit_pid != 0
            if not quit_pid:
                os.kill(pid, signal.SIGKILL)
            return checks
        os.write(fd, b"make the file\r")
        pump_until(lambda: "touch approved-file" in text())
        pump(0.3)
        checks = {"env key approval asked and saved": asked and approved,
                  "approval shown": "touch approved-file" in text(),
                  "nothing ran before the answer": not os.path.exists(os.path.join(work, "approved-file"))}
        os.write(fd, key)
        pump_until(lambda: "FINAL-ANSWER-SHOWN" in text())
        exists = os.path.exists(os.path.join(work, "approved-file"))
        if key == b"y":
            checks["ran after y"] = exists
        else:
            checks["not run after n"] = not exists
            checks["model told it was denied"] = len(BODIES) > 1 and '"is_error":true' in BODIES[1]
        checks["final answer shown"] = "FINAL-ANSWER-SHOWN" in text()
        os.write(fd, b"/quit\r")
        quit_pid = wait_exit()
        checks["quit on /quit"] = quit_pid != 0
        if not quit_pid:
            os.kill(pid, signal.SIGKILL)
    return checks


def main():
    server = http.server.HTTPServer(("127.0.0.1", 0), Fake)
    threading.Thread(target=server.serve_forever, daemon=True).start()
    passed = True
    for label, key, extra, editor in [("inline, y", b"y", [], False), ("inline, n", b"n", [], False),
                                      ("fullscreen, y", b"y", ["--fullscreen"], False),
                                      ("inline, Ctrl+G", b"y", [], True), ("fullscreen, Ctrl+G", b"y", ["--fullscreen"], True)]:
        for name, ok in scenario(server, key, extra, editor).items():
            print(("ok    " if ok else "FAIL  ") + f"{label}: {name}")
            passed &= ok
    server.shutdown()
    sys.exit(0 if passed else 1)


main()
