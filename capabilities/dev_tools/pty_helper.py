#!/usr/bin/env python3
"""PTY helper for the Managed Terminal (Python standard library only).

Usage: pty_helper.py COMMAND CWD ROWS COLS

Runs `sh -c COMMAND` on a pseudo-terminal and relays bytes. The host owns everything else (permission, buffers, limits,
process accounting); this file only provides the one thing Rust's standard library cannot: a pseudo-terminal.

  stdout  raw terminal output
  stdin   frames from the host: [type:1][length:4 big-endian][payload]
            D  data written to the terminal      R  "rows cols"      K  signal name (TERM or KILL)
  exit    the command's exit code (128+N when it was ended by signal N)

When the host closes stdin the command's process group gets SIGHUP, so nothing is left running without a host.
"""
import errno
import fcntl
import os
import pty
import select
import signal
import struct
import sys
import termios
import time


def find_shell():
    """/bin/sh does not exist everywhere (Termux has none): look in the usual places, then on PATH."""
    import shutil
    prefix = os.environ.get("PREFIX", "")
    for c in (os.environ.get("NEXDRA_SHELL"), "/bin/sh", os.path.join(prefix, "bin", "sh") if prefix else None, shutil.which("sh")):
        if c and os.access(c, os.X_OK):
            return c
    return "/bin/sh"


def set_size(fd, rows, cols):
    fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", rows, cols, 0, 0))


def main():
    command, cwd = sys.argv[1], sys.argv[2]
    rows, cols = int(sys.argv[3]), int(sys.argv[4])
    ready_r, ready_w = os.pipe()
    pid, master = pty.fork()
    if pid == 0:
        try:
            os.close(ready_w)
            os.read(ready_r, 1)  # wait until the parent has set the terminal size, so it cannot be overwritten later
            os.close(ready_r)
            os.chdir(cwd)
        except OSError as e:
            sys.stderr.write("cannot start in %s: %s\n" % (cwd, e.strerror))
            os._exit(126)
        os.execv(find_shell(), ["sh", "-c", command])
        os._exit(127)
    os.close(ready_r)
    set_size(master, rows, cols)
    os.write(ready_w, b"x")
    os.close(ready_w)
    inbuf = b""
    host_open = True
    kill_at = None
    hup_sent = False

    def signal_group(sig):
        try:
            os.killpg(pid, sig)
        except OSError:
            pass

    def handle(frame_type, payload):
        nonlocal kill_at
        if frame_type == b"D":
            view = memoryview(payload)
            while len(view):
                try:
                    n = os.write(master, view)
                except OSError:
                    return
                view = view[n:]
        elif frame_type == b"R":
            try:
                r, c = payload.decode().split()
                set_size(master, int(r), int(c))
                signal_group(signal.SIGWINCH)
            except (ValueError, OSError):
                pass
        elif frame_type == b"K":
            if payload == b"KILL":
                signal_group(signal.SIGKILL)
            else:
                signal_group(signal.SIGHUP)
                signal_group(signal.SIGTERM)
                kill_at = time.time() + 1.5

    while True:
        fds = [master] + ([0] if host_open else [])
        timeout = None
        if kill_at is not None:
            timeout = max(0.0, kill_at - time.time())
        try:
            ready, _, _ = select.select(fds, [], [], timeout)
        except InterruptedError:
            continue
        if kill_at is not None and time.time() >= kill_at:
            signal_group(signal.SIGKILL)
            kill_at = None
        if master in ready:
            try:
                data = os.read(master, 65536)
            except OSError as e:
                if e.errno != errno.EIO:
                    raise
                data = b""
            if not data:
                break
            try:
                os.write(1, data)
            except OSError:
                signal_group(signal.SIGHUP)
                break
        if host_open and 0 in ready:
            chunk = os.read(0, 65536)
            if not chunk:
                host_open = False
                if not hup_sent:
                    signal_group(signal.SIGHUP)
                    hup_sent = True
                    kill_at = time.time() + 1.5
            else:
                inbuf += chunk
                while len(inbuf) >= 5:
                    size = struct.unpack(">I", inbuf[1:5])[0]
                    if len(inbuf) < 5 + size:
                        break
                    handle(inbuf[0:1], inbuf[5:5 + size])
                    inbuf = inbuf[5 + size:]
    _, status = os.waitpid(pid, 0)
    if os.WIFSIGNALED(status):
        sys.exit(128 + os.WTERMSIG(status))
    sys.exit(os.WEXITSTATUS(status))


if __name__ == "__main__":
    main()
