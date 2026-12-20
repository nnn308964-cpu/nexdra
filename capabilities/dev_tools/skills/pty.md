# Interactive terminal sessions (pty_*)

These tools exist only in the Managed Terminal. `pty_start` runs a command on a pseudo-terminal so programs that expect a
terminal work (prompts, editors, REPLs). Starting one needs the same permission as any command. `pty_read` reads output
since a cursor (it may contain terminal control sequences), `pty_write` sends keystrokes (`\u0003` is Ctrl-C),
`pty_resize` changes the size, `pty_stop` ends the session and everything it started. A session that has ended is not
restarted: start a new one.
