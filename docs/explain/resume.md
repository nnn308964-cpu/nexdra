# resume
Summary: After a crash, a plan step that was in progress is checked before it is repeated.
Commands: none (automatic)

When a run resumes from its checkpoint, verified steps stay verified. A step that was in progress when the run stopped may already have taken effect, so your first changing call for it is refused once with the instruction to look at the real state with a read-only tool first (read the file, list the folder, check status). Repeat it only if the effect is still missing.
