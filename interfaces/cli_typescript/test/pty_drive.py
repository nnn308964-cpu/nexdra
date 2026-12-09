"""Drives a command on a real pseudo-terminal: pty_drive.py STEPS_JSON -- cmd args...
STEPS: [["send", text], ["expect", text, seconds], ["sleep", seconds]]. Prints the raw transcript to stdout,
then the exit status on the last line as `EXIT <n>`. Exits 3 with a message on stderr when an expectation fails."""
import json, os, pty, re, select, struct, sys, termios, fcntl, time

steps = json.loads(sys.argv[1])
cmd = sys.argv[sys.argv.index("--") + 1:]
pid, fd = pty.fork()
if pid == 0:
    os.execvp(cmd[0], cmd)
fcntl.ioctl(fd, termios.TIOCSWINSZ, struct.pack("HHHH", 30, 100, 0, 0))
buf = b""
full = b""

def pump(t):
    global buf, full
    end = time.time() + t
    while time.time() < end:
        r, _, _ = select.select([fd], [], [], 0.05)
        if r:
            try:
                d = os.read(fd, 65536)
            except OSError:
                return False
            if not d:
                return False
            buf += d
            full += d
    return True

fail = None
for st in steps:
    if st[0] == "send":
        # A person's Enter is its own key press; text and a newline arriving in one read are a paste, which never submits. So text
        # followed by Enter is sent as the text, then the Enter, as a keyboard does. Anything else is written as it is.
        m = re.match(r"^([^\r\n\x1b]{2,})([\r\n]+)$", st[1])
        if m:
            os.write(fd, m.group(1).encode())
            pump(0.12)
            os.write(fd, m.group(2).encode())
        else:
            os.write(fd, st[1].encode())
        pump(0.15)
    elif st[0] == "sleep":
        pump(st[1])
    elif st[0] == "expect":
        end = time.time() + st[2]
        while st[1].encode() not in buf and time.time() < end:
            if not pump(0.1):
                break
        if st[1].encode() not in buf:
            fail = f"expected {st[1]!r} within {st[2]}s"
            break
        buf = buf.split(st[1].encode(), 1)[1]  # later expectations only look at newer output
transcript = full.decode("utf8", "replace")
try:
    os.kill(pid, 0)
    if fail:
        os.kill(pid, 9)
except OSError:
    pass
_, status = os.waitpid(pid, 0)
sys.stdout.write(transcript + f"\nEXIT {os.waitstatus_to_exitcode(status)}\n")
if fail:
    sys.stderr.write(fail + "\n")
    sys.exit(3)
