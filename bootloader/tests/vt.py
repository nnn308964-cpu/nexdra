"""A very small terminal emulator for the PTY tests: it applies the control sequences the Bootloader uses (CR, LF, cursor
up/down, erase to end of line / screen, SGR ignored) to a character grid, with automatic wrapping like a real terminal,
so a test can look at what is actually on the screen instead of at the byte stream."""
import re
class Screen:
    def __init__(self, cols, rows=200):
        self.cols, self.rows = cols, rows
        self.lines = [""]; self.r = 0; self.c = 0
    def _ensure(self):
        while len(self.lines) <= self.r: self.lines.append("")
    def put(self, ch):
        if self.c >= self.cols: self.r += 1; self.c = 0
        self._ensure(); ln = self.lines[self.r].ljust(self.c)
        self.lines[self.r] = ln[:self.c] + ch + ln[self.c + 1:]; self.c += 1
    def feed(self, data):
        t = data.decode("utf-8", "replace") if isinstance(data, bytes) else data
        i = 0
        while i < len(t):
            ch = t[i]
            if ch == "\x1b":
                m = re.compile(r"\x1b\[([0-9;?]*)([A-Za-z])").match(t, i)
                if not m: i += 1; continue
                n = m.group(1); cmd = m.group(2); i = m.end(); num = int(n) if n.isdigit() else 1
                if cmd == "A": self.r = max(0, self.r - num)
                elif cmd == "B": self.r += num; self._ensure()
                elif cmd == "K": self._ensure(); self.lines[self.r] = self.lines[self.r][:self.c]
                elif cmd == "J": self._ensure(); self.lines[self.r] = self.lines[self.r][:self.c]; del self.lines[self.r + 1:]
                continue
            i += 1
            if ch == "\r": self.c = 0
            elif ch == "\n": self.r += 1; self._ensure()
            elif ch >= " ": self.put(ch)
    def text(self): return [l.rstrip() for l in self.lines]
